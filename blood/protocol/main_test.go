package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

const dm = "101@s.whatsapp.net"
const group = "200-300@g.us"

func next(t *testing.T, s *session, kind string) record {
	t.Helper()
	select {
	case r := <-s.events:
		if r["kind"] != kind {
			t.Fatalf("expected %s, received %v", kind, r["kind"])
		}
		return r
	case <-time.After(time.Second):
		t.Fatalf("timed out waiting for %s", kind)
	}
	return nil
}

func fixture(t *testing.T) *session {
	t.Helper()
	s := newSession()
	t.Cleanup(s.cancel)
	s.id = types.NewJID("100", types.DefaultUserServer)
	s.lid = types.NewJID("321", types.HiddenUserServer)
	s.timers.groupInfo = func(_ context.Context, jid types.JID) (*types.GroupInfo, error) {
		return &types.GroupInfo{JID: jid}, nil
	}
	s.connect(true)
	next(t, s, "connected")
	return s
}

func incoming(id string, p *waE2E.Message) *events.Message {
	jid, _ := chatID(dm)
	return (&events.Message{Info: types.MessageInfo{MessageSource: types.MessageSource{Chat: jid, Sender: jid}, ID: id, Timestamp: time.Unix(1234, 0)}, RawMessage: p}).UnwrapRaw()
}

func TestSendAdmission(t *testing.T) {
	s := newSession()
	defer s.cancel()
	q := request{op: "send", chat: dm, body: "test"}
	if _, ok := s.enqueue(q); ok {
		t.Fatal("accepted send before login")
	}
	s = fixture(t)
	for _, id := range []string{"", "@s.whatsapp.net", "123:5@s.whatsapp.net", "123@s.whatsapp.net@lid", "123@broadcast", "foo@s.whatsapp.net", " 101@lid", "12-10@lid", "-345@g.us", "12--1@g.us"} {
		if _, ok := s.enqueue(request{op: "send", chat: id, body: "x"}); ok {
			t.Fatal("invalid destination accepted")
		}
	}
	for _, body := range []string{"", " \t ", "x\x00y", string([]byte{255}), strings.Repeat("a", 65537)} {
		if _, ok := s.enqueue(request{op: "send", chat: dm, body: body}); ok {
			t.Fatal("invalid body accepted")
		}
	}
	first, ok := s.enqueue(q)
	if !ok || first == "" {
		t.Fatal("valid draft rejected")
	}
	q.chat = group
	q.body = "other"
	second, ok := s.enqueue(q)
	if !ok || second == first {
		t.Fatal("message id reused")
	}
	sent := <-s.requests
	if sent.chat != dm || sent.body != "test" || sent.id != first {
		t.Fatal("send leaked across chat switch")
	}
	s.handle(&events.Disconnected{})
	next(t, s, "disconnected")
	if _, ok := s.enqueue(q); ok {
		t.Fatal("accepted send during disconnect")
	}
	if s.connect(false) != nil {
		t.Fatal("stale event revived disconnected account")
	}
	s.connect(true)
	next(t, s, "connected")
	s.execute(sent)
	if next(t, s, "failed")["id"] != first {
		t.Fatal("wrong failure id")
	}
	if _, ok := s.enqueue(request{op: "read", chat: group, id: "id"}); ok {
		t.Fatal("missing group participant")
	}
	if _, ok := s.enqueue(request{op: "read", chat: group, id: "id", body: "123@lid"}); !ok {
		t.Fatal("valid receipt rejected")
	}
	s.cancel()
	if _, ok := s.enqueue(q); ok {
		t.Fatal("cancelled session accepted work")
	}
}

func TestReceiptBurstDoesNotBlockSend(t *testing.T) {
	s := fixture(t)
	for i := 0; i < cap(s.reads); i++ {
		if _, ok := s.enqueue(request{op: "read", chat: dm, id: "incoming"}); !ok {
			t.Fatal("read queue stopped early")
		}
	}
	if _, ok := s.enqueue(request{op: "read", chat: dm, id: "overflow"}); ok {
		t.Fatal("unbounded queue")
	}
	if _, ok := s.enqueue(request{op: "send", chat: group, body: "to group"}); !ok {
		t.Fatal("send blocked by reads")
	}
	if q := <-s.requests; q.chat != group || q.op != "send" {
		t.Fatal("wrong recipient or order")
	}
}

func TestEvents(t *testing.T) {
	s := fixture(t)
	msg := incoming("before", &waE2E.Message{Conversation: proto.String("sample")})
	s.handle(msg)
	if r := next(t, s, "message"); r["chat"] != dm || r["body"] != "sample" || r["history"] != false {
		t.Fatal("wrong direct payload")
	}
	key := &waCommon.MessageKey{ID: proto.String("before")}
	s.handle(incoming("reaction", &waE2E.Message{ReactionMessage: &waE2E.ReactionMessage{Key: key, Text: proto.String("👍")}}))
	if r := next(t, s, "reaction"); r["id"] != "before" || r["body"] != "👍" {
		t.Fatal("reaction missed target")
	}
	s.handle(incoming("remove", &waE2E.Message{ProtocolMessage: &waE2E.ProtocolMessage{Type: waE2E.ProtocolMessage_REVOKE.Enum(), Key: key}}))
	if r := next(t, s, "delete"); r["id"] != "before" {
		t.Fatal("delete missed target")
	}
	s.handle(&events.Receipt{MessageSource: msg.Info.MessageSource, MessageIDs: []types.MessageID{"a", "b"}, Type: types.ReceiptTypeRead})
	for _, id := range []string{"a", "b"} {
		if r := next(t, s, "receipt"); r["id"] != id || r["type"] != "read" || r["chat"] != dm {
			t.Fatal("receipt mismatch")
		}
	}
	source := msg.Info.MessageSource
	source.IsFromMe = true
	s.handle(&events.Receipt{MessageSource: source, MessageIDs: []types.MessageID{"a"}, Type: types.ReceiptTypeRead})
	if len(s.events) != 0 {
		t.Fatal("own read receipt would advance outbound status")
	}
}
func TestHistoryOrderingAndEdit(t *testing.T) {
	s := fixture(t)
	item := func(epoch uint64, id string, p *waE2E.Message) *waHistorySync.HistorySyncMsg {
		return &waHistorySync.HistorySyncMsg{Message: &waWeb.WebMessageInfo{MessageTimestamp: &epoch, Message: p, Key: &waCommon.MessageKey{ID: &id}}}
	}
	before := item(1, "id", &waE2E.Message{Conversation: proto.String("before")})
	jid, _ := chatID(dm)
	edit := s.online.Load().BuildEdit(jid, "id", &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{Text: proto.String("after")}})
	wrapped := item(2, "edit", edit)
	flat := item(3, "edit2", edit.GetEditedMessage().GetMessage())
	h := &waHistorySync.Conversation{ID: proto.String(dm), Name: proto.String("Sample"), Messages: []*waHistorySync.HistorySyncMsg{flat, nil, wrapped, before}}
	s.handle(&events.HistorySync{Data: &waHistorySync.HistorySync{Conversations: []*waHistorySync.Conversation{nil, h}}})
	if next(t, s, "chat")["name"] != "Sample" {
		t.Fatal("chat title lost")
	}
	if r := next(t, s, "message"); r["id"] != "id" || r["body"] != "before" || r["history"] != true {
		t.Fatal("history incomplete")
	}
	for range 2 {
		if r := next(t, s, "edit"); r["id"] != "id" || r["body"] != "after" || r["chat"] != dm {
			t.Fatal("history edit misrouted")
		}
	}
	if h.Messages[0] != flat {
		t.Fatal("mutated protocol event")
	}
}
func TestPrivateMessages(t *testing.T) {
	s := fixture(t)
	p := &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Caption: proto.String("should not be stored")}}
	wrapped := &waE2E.FutureProofMessage{Message: p}
	for _, m := range []*waE2E.Message{{ViewOnceMessage: wrapped}, {ViewOnceMessageV2: wrapped}, {EphemeralMessage: wrapped}, {ImageMessage: &waE2E.ImageMessage{ViewOnce: proto.Bool(true), Caption: p.ImageMessage.Caption}}} {
		s.handle(incoming("ref", m))
		r := next(t, s, "message")
		if r["body"] != nil || r["media"] != nil || r["mime"] != nil {
			t.Fatal("private content leaked")
		}
	}
}

func TestPrivateStore(t *testing.T) {
	dir := t.TempDir()
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "tab ?# file.db")
	ctx := context.Background()
	for range 2 {
		db, dev, err := openDevice(ctx, path)
		if err != nil {
			t.Fatal(err)
		}
		if dev.ID != nil {
			t.Fatal("fresh store already linked")
		}
		if err := db.Close(); err != nil {
			t.Fatal(err)
		}
	}
	if info, err := os.Stat(path); err != nil || info.Mode().Perm() != 0600 {
		t.Fatal("insecure device file")
	}
	alt := filepath.Join(dir, "alias.db")
	if err := os.Symlink(path, alt); err != nil {
		t.Fatal(err)
	}
	if _, _, err := openDevice(ctx, alt); err == nil {
		t.Fatal("accepted symlink to device store")
	}
	if err := os.Chmod(path, 0644); err != nil {
		t.Fatal(err)
	}
	if _, _, err := openDevice(ctx, path); err == nil {
		t.Fatal("accepted exposed device store")
	}
}
func TestCancellation(t *testing.T) {
	s := newSession()
	t.Cleanup(s.cancel)
	codes := make(chan whatsmeow.QRChannelItem)
	var wg sync.WaitGroup
	wg.Go(func() { s.listenQR(codes) })
	for range cap(s.events) {
		s.post(record{"kind": "test"})
	}
	wg.Go(func() { s.post(record{"kind": "test"}) })
	wg.Go(func() {
		for range 100 {
			s.enqueue(request{op: "send", body: "xyz", chat: dm})
		}
	})
	wg.Go(func() {
		s.handle(&events.PairSuccess{ID: types.NewJID("101", types.DefaultUserServer)})
		s.connect(true)
	})
	done := make(chan struct{})
	go func() { wg.Wait(); close(done) }()
	s.cancel()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("shutdown blocked on an abandoned channel")
	}
}

func TestShutdownDrain(t *testing.T) {
	s := newSession()
	for i := 0; i < cap(s.events); i++ {
		s.emit(record{"index": i})
	}
	s.cancel()
	s.emit(record{"kind": "loggedout"})
	for i := 0; i < cap(s.events); i++ {
		if s.nextEvent()["index"] != i {
			t.Fatal("changed event order")
		}
	}
	if s.nextEvent()["kind"] != "loggedout" || s.nextEvent() != nil {
		t.Fatal("lost shutdown event")
	}
}
