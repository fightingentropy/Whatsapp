package main

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"google.golang.org/protobuf/proto"
)

func sampleUpload() whatsmeow.UploadResponse {
	return whatsmeow.UploadResponse{
		URL:           "https://invalid.example/no-network",
		DirectPath:    "/synthetic?x=y",
		FileLength:    5,
		MediaKey:      bytes.Repeat([]byte{3}, 32),
		FileSHA256:    bytes.Repeat([]byte{5}, 32),
		FileEncSHA256: bytes.Repeat([]byte{7}, 32),
	}
}

func TestAttachmentEvents(t *testing.T) {
	s := fixture(t)
	u := sampleUpload()
	for _, test := range []struct{ mime, kind string }{
		{"image/jpeg", "image"}, {"image/png", "image"}, {"image/webp", "image"}, {"video/mp4", "video"},
		{"audio/ogg", "audio"}, {"audio/mp4", "audio"}, {"application/pdf", "document"}, {"text/plain", "document"}, {"image/webp", "sticker"},
	} {
		p := uploadMessage(u, test.mime, "sample.pdf")
		if test.kind == "sticker" {
			p = &waE2E.Message{StickerMessage: &waE2E.StickerMessage{
				FileLength: &u.FileLength, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileSHA256: u.FileSHA256,
				FileEncSHA256: u.FileEncSHA256, Mimetype: &test.mime,
			}}
		}
		s.handle(incoming("sample", p))
		r := next(t, s, "message")
		if r["type"] != test.kind || r["mime"] != test.mime {
			t.Fatalf("wrong %s projection", test.kind)
		}
		token, ok := r["media"].(string)
		if !ok {
			t.Fatal("missing media descriptor")
		}
		d, ok := s.decodeDescriptor(dm, token)
		if !ok || d.Path != u.DirectPath || d.Length != u.FileLength || d.Kind != test.kind ||
			!bytes.Equal(d.Key, u.MediaKey) || !bytes.Equal(d.Hash, u.FileSHA256) || !bytes.Equal(d.EncryptedHash, u.FileEncSHA256) {
			t.Fatal("media descriptor roundtrip failed")
		}
		if _, ok := s.decodeDescriptor(group, token); ok {
			t.Fatal("another chat could reuse a descriptor")
		}
		if test.kind == "document" && r["body"] != "sample.pdf" {
			t.Fatal("document lost filename")
		}
	}
	private := uploadMessage(u, "image/jpeg", "image.jpg")
	private.ImageMessage.ViewOnce = proto.Bool(true)
	s.handle(incoming("private", private))
	if next(t, s, "message")["media"] != nil {
		t.Fatal("view once download descriptor escaped")
	}
	private.ImageMessage.ViewOnce = nil
	private.ImageMessage.ContextInfo = &waE2E.ContextInfo{Expiration: proto.Uint32(123)}
	s.handle(incoming("private", private))
	if next(t, s, "message")["media"] != nil {
		t.Fatal("ephemeral download descriptor escaped")
	}
}

func TestMediaAdmission(t *testing.T) {
	s := fixture(t)
	dir := t.TempDir()
	dest := filepath.Join(dir, "result.bin")
	for _, bad := range []string{"", "ABC%", "e30=", strings.Repeat("A", 65537)} {
		if _, ok := s.queueMedia("download", dm, bad, dest); ok {
			t.Fatal("invalid descriptor accepted")
		}
	}
	for _, change := range []func(*whatsmeow.UploadResponse){
		func(u *whatsmeow.UploadResponse) { u.FileLength = maxMedia + 1 },
		func(u *whatsmeow.UploadResponse) { u.FileLength = 0 },
		func(u *whatsmeow.UploadResponse) { u.MediaKey = nil },
		func(u *whatsmeow.UploadResponse) { u.DirectPath = "https://invalid.example/file" },
		func(u *whatsmeow.UploadResponse) { u.DirectPath = "//invalid.example/file" },
		func(u *whatsmeow.UploadResponse) { u.FileSHA256 = u.FileEncSHA256 },
	} {
		u := sampleUpload()
		change(&u)
		s.handle(incoming("bad", uploadMessage(u, "image/jpeg", "file")))
		if next(t, s, "message")["media"] != nil {
			t.Fatal("exposed invalid download descriptor")
		}
	}
	input := filepath.Join(dir, "source")
	if err := os.WriteFile(input, []byte("hello"), 0600); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(dir, "alias")
	if err := os.Symlink(input, alias); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"relative", dir, dest, alias} {
		if _, ok := s.queueMedia("send", dm, "application/pdf", path); ok {
			t.Fatal("unsafe source accepted")
		}
	}
	if _, ok := s.queueMedia("send", dm, "invalid\r\ntext", input); ok {
		t.Fatal("invalid MIME accepted")
	}
	if id, ok := s.queueMedia("send", dm, "text/plain; charset=utf-8", input); !ok || id == "" {
		t.Fatal("valid document refused")
	}
	job := <-s.transfers
	if b, err := readSource(job); err != nil || string(b) != "hello" {
		t.Fatal("read failed")
	}
	if err := os.Rename(input, input+"-moved"); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(input, []byte("world"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := readSource(job); err == nil {
		t.Fatal("uploaded replacement file")
	}
	if err := os.Truncate(input, maxMedia+1); err != nil {
		t.Fatal(err)
	}
	if _, ok := s.queueMedia("send", dm, "application/pdf", input); ok {
		t.Fatal("oversized upload accepted")
	}
	s.disconnect("disconnected")
	next(t, s, "disconnected")
	s.transferOne(job)
	if r := next(t, s, "failed"); r["chat"] != dm || r["id"] != job.id {
		t.Fatal("stale operation was not rejected")
	}
}

func TestDownloadPublication(t *testing.T) {
	s := fixture(t)
	s.handle(incoming("doc", uploadMessage(sampleUpload(), "application/pdf", "doc.pdf")))
	token := next(t, s, "message")["media"].(string)
	dir := t.TempDir()
	path := filepath.Join(dir, "sample.pdf")
	id, ok := s.queueMedia("download", dm, token, path)
	if !ok || id == "" {
		t.Fatal("download rejected")
	}
	q := <-s.transfers
	if q.id != id || q.chat != dm || q.path != path {
		t.Fatal("wrong transfer metadata")
	}
	ctx := context.Background()
	write := func(value string) fetchMedia {
		return func(_ context.Context, _ whatsmeow.DownloadableMessage, f whatsmeow.File) error {
			_, err := io.Copy(f, strings.NewReader(value))
			return err
		}
	}
	bad := []fetchMedia{
		write("bad"),
		write(strings.Repeat("x", 1000)),
		func(_ context.Context, _ whatsmeow.DownloadableMessage, f whatsmeow.File) error {
			if _, err := f.Write([]byte("hello")); err != nil {
				t.Fatal(err)
			}
			return errors.New("integrity error")
		},
	}
	for _, attempt := range bad {
		if err := s.download(ctx, q, attempt); err == nil {
			t.Fatal("download published invalid data")
		}
		if entries, err := os.ReadDir(dir); err != nil || len(entries) > 0 {
			t.Fatal("partial attachment leaked")
		}
	}
	if err := s.download(ctx, q, write("hello")); err != nil {
		t.Fatal(err)
	}
	if info, err := os.Stat(path); err != nil || info.Mode().Perm() != 0600 {
		t.Fatal("download permissions")
	}
	if _, ok := s.queueMedia("download", dm, token, path); ok {
		t.Fatal("existing destination accepted")
	}
	if err := s.download(ctx, q, write("world")); err == nil {
		t.Fatal("overwrote preexisting destination")
	}
	if got, err := os.ReadFile(path); err != nil || string(got) != "hello" {
		t.Fatal("destination content changed")
	}
	s.disconnect("disconnected")
	next(t, s, "disconnected")
	s.transferOne(q)
	if r := next(t, s, "download_failed"); r["id"] != id || r["path"] != path || r["chat"] != dm {
		t.Fatal("wrong download result")
	}
}

func TestVoiceNote(t *testing.T) {
	s := fixture(t)
	take := voicePacket{ogg: make([]byte, 60), waveform: bytes.Repeat([]byte{43}, 64), seconds: 15}
	copy(take.ogg, "OggS\x00\x02")
	copy(take.ogg[28:], "OpusHead")
	for _, bad := range []voicePacket{{}, {take.ogg, take.waveform, 601}, {take.ogg, take.waveform[:63], 30}, {take.ogg[:4], take.waveform, 4}} {
		if _, ok := s.queueVoice(dm, bad); ok {
			t.Fatal("malformed voice admitted")
		}
	}
	if _, ok := s.queueVoice("abc", take); ok {
		t.Fatal("invalid voice recipient")
	}
	id, ok := s.queueVoice(dm, take)
	if !ok || id == "" {
		t.Fatal("failed to queue voice")
	}
	q := <-s.transfers
	if q.chat != dm || q.id != id || q.voice == nil || q.path != "" {
		t.Fatal("voice transfer binding")
	}
	m := uploadMessage(sampleUpload(), q.mime, "")
	q.voice.apply(m.AudioMessage)
	audio := m.AudioMessage
	if !audio.GetPTT() || audio.GetSeconds() != 15 || len(audio.GetWaveform()) != 64 || audio.GetMimetype() != "audio/ogg; codecs=opus" {
		t.Fatal("incorrect push-to-talk metadata")
	}
	r := record{"kind": "sent", "chat": dm, "id": id}
	recordSentMedia(r, m)
	s.post(r)
	event := next(t, s, "sent")
	token, _ := event["media"].(string)
	if _, ok = s.decodeDescriptor(dm, token); !ok || event["type"] != "audio" || event["path"] != nil {
		t.Fatal("sent message descriptor")
	}
	preview := filepath.Join(t.TempDir(), "take")
	if _, ok = s.queueMedia("preview", group, token, preview); ok {
		t.Fatal("wrong chat preview accepted")
	}
	if _, ok = s.queueMedia("preview", dm, token, preview); !ok {
		t.Fatal("valid preview refused")
	}
	s.disconnect("disconnected")
	next(t, s, "disconnected")
	s.transferOne(<-s.transfers)
	if r := next(t, s, "preview_failed"); r["path"] != nil {
		t.Fatal("preview path leaked")
	}
	s.transferOne(q)
	next(t, s, "failed")
}

func TestCaptionAndMediaReply(t *testing.T) {
	s := fixture(t)
	path := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(path, []byte("data"), 0600); err != nil {
		t.Fatal(err)
	}
	reply := action("reply", dm, dm, "0", "", "quoted")
	for _, mime := range []string{"image/jpeg", "video/mp4", "application/pdf", "audio/ogg"} {
		text := "caption"
		if mime == "audio/ogg" {
			text = ""
		}
		id, ok := s.queueAttachment("send", dm, mime, path, text, reply.id, reply.body)
		if !ok || id == reply.id {
			t.Fatal("media reply failed", mime)
		}
		msg := (<-s.transfers).message(sampleUpload())
		c := messageContext(msg)
		if c.GetStanzaID() != reply.id || c.GetQuotedMessage().GetConversation() != "quoted" || msg.GetImageMessage().GetCaption()+msg.GetVideoMessage().GetCaption()+msg.GetDocumentMessage().GetCaption() != text {
			t.Fatal("missing attachment context", mime)
		}
	}
	for _, bad := range []string{"", "[]", action("reply", dm, dm, "0", "hidden", "quoted").body, action("reply", dm, me, "0", "", "quoted").body} {
		if _, ok := s.queueAttachment("send", dm, "image/jpeg", path, "", reply.id, bad); ok {
			t.Fatal("accepted invalid reply")
		}
	}
	if _, ok := s.queueAttachment("send", dm, "audio/ogg", path, "caption", "", ""); ok {
		t.Fatal("accepted unsupported caption")
	}
}

func TestStickerAndGIFProjection(t *testing.T) {
	s := fixture(t)
	file := filepath.Join(t.TempDir(), "media")
	if err := os.WriteFile(file, []byte("local"), 0600); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct{ mime, kind string }{{"image/webp; sticker=1", "sticker"}, {"video/mp4; gif=1", "video"}} {
		if _, ok := s.queueMedia("send", dm, tc.mime, file); !ok {
			t.Fatal("rejected", tc.mime)
		}
		msg := (<-s.transfers).message(sampleUpload())
		*contextField(msg) = &waE2E.ContextInfo{MentionedJID: []string{dm, "bad", group}}
		s.handle(incoming("media", msg))
		r := next(t, s, "message")
		mentions, _ := r["mentions"].([]string)
		if r["type"] != tc.kind || len(mentions) != 1 || mentions[0] != dm || r["size"] != uint64(5) {
			t.Fatal("incorrect media projection", tc.kind)
		}
		if tc.kind == "video" && r["gif"] != true {
			t.Fatal("missing gif flag")
		}
		sent := record{}
		recordSentMedia(sent, msg)
		if sent["type"] != tc.kind {
			t.Fatal("wrong ack kind")
		}
	}
	for _, mime := range []string{"application/pdf; sticker=1", "image/png; gif=1", "image/webp; gif=1; sticker=1"} {
		if _, ok := s.queueMedia("send", dm, mime, file); ok {
			t.Fatal("accepted invalid media flag")
		}
	}
}
