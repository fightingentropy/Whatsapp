package main

// #include <stdlib.h>
import "C"

import (
	"bytes"
	"unsafe"

	"go.mau.fi/whatsmeow/proto/waE2E"
	"google.golang.org/protobuf/proto"
)

// A voice take is immutable after the explicit Send action. Never retain
// borrowed C pointers, microphone paths or credentials in the protocol queue.
type voicePacket struct {
	ogg      []byte
	waveform []byte
	seconds  uint32
}

func (v voicePacket) apply(audio *waE2E.AudioMessage) {
	audio.PTT = proto.Bool(true)
	audio.Seconds = proto.Uint32(v.seconds)
	audio.Waveform = v.waveform
	audio.Mimetype = proto.String("audio/ogg; codecs=opus")
}

func recordSentMedia(r record, msg *waE2E.Message) {
	// The session's post() binds the descriptor to the verified archive
	// identity, as for incoming media. Do not expose the local source path.
	switch {
	case msg.AudioMessage != nil:
		r["type"], r["media"] = "audio", msg.AudioMessage
	case msg.StickerMessage != nil:
		r["type"], r["media"] = "sticker", msg.StickerMessage
	case msg.ImageMessage != nil:
		r["type"], r["media"] = "image", msg.ImageMessage
	case msg.VideoMessage != nil:
		r["type"], r["media"] = "video", msg.VideoMessage
	case msg.DocumentMessage != nil:
		r["type"], r["media"] = "document", msg.DocumentMessage
	}
}

const maxTake = 16 << 20

func (s *session) queueVoice(chat string, v voicePacket) (string, bool) {
	return s.queueVoiceReply(chat, v, "", "")
}

func (s *session) queueVoiceReply(chat string, v voicePacket, id, payload string) (string, bool) {
	account := s.online.Load()
	if account == nil || s.unlinking.Load() || s.Err() != nil || v.seconds == 0 || v.seconds > 600 || len(v.waveform) != 64 || len(v.ogg) > maxTake ||
		len(v.ogg) < 47 || !bytes.HasPrefix(v.ogg, []byte("OggS\x00\x02")) || !bytes.Equal(v.ogg[28:36], []byte("OpusHead")) {
		return "", false
	}
	if _, ok := chatID(chat); !ok {
		return "", false
	}
	q := transfer{request: request{op: "voice", chat: chat, target: s.canonical(chat), connection: account, id: account.GenerateMessageID()}, mime: "audio/ogg", voice: &v}
	if !s.bindMediaReply(&q, id, payload) {
		return "", false
	}
	select {
	case s.transfers <- q:
		return q.id, true
	default:
		return "", false
	}
}

//export DeskVoice
func DeskVoice(chat *C.char, data *C.uchar, length C.size_t, seconds C.uint, waveform *C.uchar, count C.size_t) *C.char {
	return DeskSendVoice(chat, data, length, seconds, waveform, count, nil, nil)
}

//export DeskSendVoice
func DeskSendVoice(chat *C.char, data *C.uchar, length C.size_t, seconds C.uint, waveform *C.uchar, count C.size_t, replyID, replyJSON *C.char) *C.char {
	s := active.Load()
	if s == nil || chat == nil || data == nil || length < 47 || length > maxTake || waveform == nil || count != 64 {
		return nil
	}
	take := voicePacket{C.GoBytes(unsafe.Pointer(data), C.int(length)), C.GoBytes(unsafe.Pointer(waveform), 64), uint32(seconds)}
	id, ok := s.queueVoiceReply(C.GoString(chat), take, C.GoString(replyID), C.GoString(replyJSON))
	if !ok {
		return nil
	}
	return C.CString(id)
}
