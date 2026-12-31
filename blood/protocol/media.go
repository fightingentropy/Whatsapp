package main

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"io"
	"mime"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"time"
	"unicode/utf8"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
)

const maxMedia = 64 << 20

// Only the fields needed by whatsmeow.DownloadToFile leave the protocol
// adapter. Never retain a whole protobuf, quoted text, thumbnail or remote URL.
// This opaque capability is private device data. Do not log it.
type descriptor struct {
	Chat, Kind, Path         string
	Length                   uint64
	Key, Hash, EncryptedHash []byte
}

func (d descriptor) GetMediaType() whatsmeow.MediaType {
	switch d.Kind {
	case "image", "sticker":
		return whatsmeow.MediaImage
	case "audio":
		return whatsmeow.MediaAudio
	case "video":
		return whatsmeow.MediaVideo
	case "document":
		return whatsmeow.MediaDocument
	default:
		return ""
	}
}
func (d descriptor) GetDirectPath() string    { return d.Path }
func (d descriptor) GetMediaKey() []byte      { return d.Key }
func (d descriptor) GetFileSHA256() []byte    { return d.Hash }
func (d descriptor) GetFileEncSHA256() []byte { return d.EncryptedHash }
func (d descriptor) valid(chat string) bool {
	if d.Chat != chat || d.Length == 0 || d.Length > maxMedia || d.GetMediaType() == "" ||
		len(d.Path) > 8192 || !strings.HasPrefix(d.Path, "/") || strings.HasPrefix(d.Path, "//") ||
		strings.ContainsAny(d.Path, "\\# \t\r\n") || len(d.Key) != 32 || len(d.Hash) != 32 ||
		len(d.EncryptedHash) != 32 || bytes.Equal(d.Hash, d.EncryptedHash) {
		return false
	}
	u, err := url.ParseRequestURI(d.Path)
	return err == nil && u.Host == "" && u.Scheme == ""
}

type attachment interface {
	whatsmeow.DownloadableMessage
	GetFileLength() uint64
	GetMimetype() string
}

func attach(r record, media attachment) {
	chat, _ := r["chat"].(string)
	kind, _ := r["type"].(string)
	d := descriptor{Chat: chat, Kind: kind, Path: media.GetDirectPath(), Length: media.GetFileLength(), Key: media.GetMediaKey(), Hash: media.GetFileSHA256(), EncryptedHash: media.GetFileEncSHA256()}
	if !d.valid(chat) {
		return
	}
	b, err := json.Marshal(d)
	if err != nil {
		return
	}
	r["media"] = base64.StdEncoding.EncodeToString(b)
	m, ok := cleanMIME(media.GetMimetype())
	if !ok {
		m = "application/octet-stream"
	}
	r["mime"] = m
	r["size"] = d.Length
	switch v := media.(type) {
	case *waE2E.ImageMessage:
		r["width"], r["height"] = v.GetWidth(), v.GetHeight()
	case *waE2E.StickerMessage:
		r["width"], r["height"] = v.GetWidth(), v.GetHeight()
	case *waE2E.VideoMessage:
		r["width"], r["height"], r["seconds"], r["gif"] = v.GetWidth(), v.GetHeight(), v.GetSeconds(), v.GetGifPlayback()
	case *waE2E.AudioMessage:
		r["ptt"], r["seconds"] = v.GetPTT(), v.GetSeconds()
		if wave := v.GetWaveform(); len(wave) > 0 && len(wave) <= 256 {
			r["waveform"] = base64.StdEncoding.EncodeToString(wave)
		}
	}
}

func (s *session) decodeDescriptor(chat, token string) (descriptor, bool) {
	var d descriptor
	if len(token) > 65536 {
		return d, false
	}
	raw, err := base64.StdEncoding.Strict().DecodeString(token)
	if err != nil || json.Unmarshal(raw, &d) != nil || !d.valid(d.Chat) {
		return descriptor{}, false
	}
	// Before the first alternate address arrives, a stored token may
	// refer to a LID. An exact match or verified LID->phone mapping is
	// required. Preserve the original opaque token on disk.
	if d.Chat != chat && s.canonical(d.Chat) != chat {
		return descriptor{}, false
	}
	return d, true
}

func cleanMIME(v string) (string, bool) {
	if len(v) > 256 || strings.ContainsAny(v, "\r\n\x00") {
		return "", false
	}
	m, _, err := mime.ParseMediaType(v)
	return m, err == nil && strings.Contains(m, "/") && !strings.Contains(m, "*")
}

func uploadKind(mime string) whatsmeow.MediaType {
	switch mime {
	case "image/jpeg", "image/png", "image/webp":
		return whatsmeow.MediaImage
	case "video/mp4", "video/3gpp":
		return whatsmeow.MediaVideo
	case "audio/aac", "audio/mpeg", "audio/ogg", "audio/mp4", "audio/opus":
		return whatsmeow.MediaAudio
	default:
		return whatsmeow.MediaDocument
	}
}
func uploadMessage(u whatsmeow.UploadResponse, mime, name string) *waE2E.Message {
	switch uploadKind(mime) {
	case whatsmeow.MediaImage:
		return &waE2E.Message{ImageMessage: &waE2E.ImageMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileLength: &u.FileLength, FileSHA256: u.FileSHA256, FileEncSHA256: u.FileEncSHA256, Mimetype: &mime}}
	case whatsmeow.MediaVideo:
		return &waE2E.Message{VideoMessage: &waE2E.VideoMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileLength: &u.FileLength, FileSHA256: u.FileSHA256, FileEncSHA256: u.FileEncSHA256, Mimetype: &mime, StreamingSidecar: u.StreamingSidecar}}
	case whatsmeow.MediaAudio:
		return &waE2E.Message{AudioMessage: &waE2E.AudioMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileLength: &u.FileLength, FileSHA256: u.FileSHA256, FileEncSHA256: u.FileEncSHA256, Mimetype: &mime, StreamingSidecar: u.StreamingSidecar}}
	default:
		return &waE2E.Message{DocumentMessage: &waE2E.DocumentMessage{URL: &u.URL, DirectPath: &u.DirectPath, MediaKey: u.MediaKey, FileLength: &u.FileLength, FileSHA256: u.FileSHA256, FileEncSHA256: u.FileEncSHA256, Mimetype: &mime, FileName: &name, Title: &name}}
	}
}

type transfer struct {
	request
	path, mime, caption string
	sticker, gif        bool
	source              os.FileInfo
	media               descriptor
	voice               *voicePacket
}

func (s *session) queueMedia(op, jid, item, path string) (string, bool) {
	return s.queueAttachment(op, jid, item, path, "", "", "")
}

func (s *session) bindMediaReply(q *transfer, id, payload string) bool {
	if id == "" && payload == "" {
		return true
	}
	to, ok := chatID(q.target)
	if !ok {
		return false
	}
	reply := q.request
	reply.op, reply.id, reply.body = "reply", id, payload
	if !s.bindAction(&reply, to, true) {
		return false
	}
	q.ref = reply.ref
	return true
}

func (q transfer) message(uploaded whatsmeow.UploadResponse) *waE2E.Message {
	msg := uploadMessage(uploaded, q.mime, filepath.Base(q.path))
	if q.sticker {
		msg = &waE2E.Message{StickerMessage: &waE2E.StickerMessage{
			URL: &uploaded.URL, DirectPath: &uploaded.DirectPath, MediaKey: uploaded.MediaKey,
			FileLength: &uploaded.FileLength, FileSHA256: uploaded.FileSHA256, FileEncSHA256: uploaded.FileEncSHA256, Mimetype: &q.mime,
		}}
	}
	if q.gif {
		msg.VideoMessage.GifPlayback = &q.gif
	}
	if q.voice != nil {
		q.voice.apply(msg.AudioMessage)
	}
	if field := contextField(msg); field != nil {
		*field = q.replyContext()
	}
	if q.caption != "" {
		switch {
		case msg.ImageMessage != nil:
			msg.ImageMessage.Caption = &q.caption
		case msg.VideoMessage != nil:
			msg.VideoMessage.Caption = &q.caption
		case msg.DocumentMessage != nil:
			msg.DocumentMessage.Caption = &q.caption
		}
	}
	return msg
}

func (s *session) queueAttachment(op, jid, item, path, caption, id, payload string) (string, bool) {
	account := s.online.Load()
	if account == nil || s.unlinking.Load() || s.Err() != nil || !filepath.IsAbs(path) || filepath.Clean(path) != path || !utf8.ValidString(path) {
		return "", false
	}
	if _, ok := chatID(jid); !ok {
		return "", false
	}
	q := transfer{request: request{op: op, chat: jid, target: s.canonical(jid), connection: account}, path: path}
	info, err := os.Lstat(path)
	switch op {
	case "send":
		if err != nil || !info.Mode().IsRegular() || info.Size() <= 0 || info.Size() > maxMedia {
			return "", false
		}
		mediaType, ok := cleanMIME(item)
		if !ok {
			return "", false
		}
		_, params, _ := mime.ParseMediaType(item)
		q.sticker = params["sticker"] == "1"
		q.gif = params["gif"] == "1"
		if (q.sticker && mediaType != "image/webp") || (q.gif && mediaType != "video/mp4") {
			return "", false
		}
		if caption != "" && (q.sticker || !validText(caption) || uploadKind(mediaType) == whatsmeow.MediaAudio) {
			return "", false
		}
		if !s.bindMediaReply(&q, id, payload) {
			return "", false
		}
		q.source, q.mime, q.caption = info, mediaType, caption
	case "download", "preview":
		if !os.IsNotExist(err) {
			return "", false
		}
		d, ok := s.decodeDescriptor(q.target, item)
		if !ok {
			return "", false
		}
		q.media = d
	default:
		return "", false
	}
	q.id = account.GenerateMessageID()
	select {
	case s.transfers <- q:
		return q.id, true
	default:
		return "", false
	}
}

func readSource(q transfer) ([]byte, error) {
	// A queued attachment can be replaced before this worker gets to it.
	f, err := os.OpenFile(q.path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	same := func() bool {
		st, err := f.Stat()
		return err == nil && st.Mode().IsRegular() && os.SameFile(st, q.source) && st.Size() == q.source.Size() && st.ModTime().Equal(q.source.ModTime())
	}
	if q.source == nil || q.source.Size() <= 0 || q.source.Size() > maxMedia || !same() {
		return nil, os.ErrInvalid
	}
	body := make([]byte, q.source.Size())
	if _, err := io.ReadFull(f, body); err != nil {
		return nil, err
	}
	if !same() {
		return nil, os.ErrInvalid
	}
	return body, nil
}

// Hide os.File.ReadFrom so io.Copy must use this bounded writer. Allow a
// small amount of wire-format overhead and verify the exact size afterward.
type boundedFile struct {
	whatsmeow.File
	limit int64
}

func (b boundedFile) Write(p []byte) (int, error) {
	pos, err := b.Seek(0, io.SeekCurrent)
	if err != nil || pos < 0 || int64(len(p)) > b.limit-pos {
		return 0, os.ErrInvalid
	}
	return b.File.Write(p)
}
func (b boundedFile) WriteAt(p []byte, off int64) (int, error) {
	if off < 0 || int64(len(p)) > b.limit-off {
		return 0, os.ErrInvalid
	}
	return b.File.WriteAt(p, off)
}
func (b boundedFile) Truncate(size int64) error {
	if size < 0 || size > b.limit {
		return os.ErrInvalid
	}
	return b.File.Truncate(size)
}

type fetchMedia func(context.Context, whatsmeow.DownloadableMessage, whatsmeow.File) error

func (s *session) download(ctx context.Context, q transfer, fetch fetchMedia) error {
	bound := func() bool { return q.media.Chat == q.target || s.canonical(q.media.Chat) == q.target }
	if !q.media.valid(q.media.Chat) || !bound() {
		return os.ErrInvalid
	}
	f, err := os.CreateTemp(filepath.Dir(q.path), ".download-*")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	err = fetch(ctx, q.media, boundedFile{f, int64(q.media.Length) + 64})
	st, statErr := f.Stat()
	closeErr := f.Close()
	if err != nil {
		return err
	}
	if statErr != nil || closeErr != nil || st.Size() != int64(q.media.Length) {
		return os.ErrInvalid
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	// Link publishes a complete verified file in one operation. It fails if
	// anything, even a dangling symlink, already occupies the destination.
	if !bound() {
		return os.ErrPermission
	}
	return os.Link(f.Name(), q.path)
}

func (s *session) transferLoop() {
	for {
		select {
		case <-s.Done():
			return
		case q := <-s.transfers:
			if s.Err() != nil {
				return
			}
			s.transferOne(q)
		}
	}
}

func (s *session) transferOne(q transfer) {
	r := record{"kind": "failed", "chat": q.chat, "id": q.id}
	defer s.post(r)
	ctx, cancel := context.WithTimeout(s, 2*time.Minute)
	defer cancel()
	to, ok := chatID(q.target)
	ready := func() bool {
		return ok && !s.unlinking.Load() && ctx.Err() == nil && q.connection != nil && s.online.Load() == q.connection && s.client.IsLoggedIn() && s.targetCurrent(q.request)
	}
	if q.op == "download" || q.op == "preview" {
		ok := ready() && s.download(ctx, q, s.client.DownloadToFile) == nil
		if q.op == "preview" {
			r["kind"] = "preview_failed"
			if ok {
				r["kind"] = "previewed"
			}
		} else {
			r["path"] = q.path
			r["kind"] = "download_failed"
			if ok {
				r["kind"] = "downloaded"
			}
		}
		return
	}
	r["own"] = true
	if !ready() {
		return
	}
	var data []byte
	var err error
	if q.voice != nil {
		data = q.voice.ogg
	} else {
		data, err = readSource(q)
	}
	if err != nil || !ready() {
		return
	}
	uploaded, err := s.client.Upload(ctx, data, uploadKind(q.mime))
	if err != nil || !ready() {
		return
	}
	msg := q.message(uploaded)
	timed, ok := s.prepareMessage(ctx, q.request, to, msg)
	if !ok || !ready() {
		return
	}
	if timed {
		r["timed"] = true
	}
	resp, err := s.client.SendMessage(ctx, to, msg, whatsmeow.SendRequestExtra{ID: q.id})
	if err == nil {
		r["kind"] = "sent"
		r["epoch"] = resp.Timestamp.Unix()
		if !timed {
			recordSentMedia(r, msg)
		}
	}
}
