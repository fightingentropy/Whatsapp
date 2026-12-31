package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

const testLID = "555@lid"

func aliasedMessage() *events.Message {
	m := incoming("m", &waE2E.Message{Conversation: proto.String("sample")})
	m.Info.Chat, _ = chatID(testLID)
	m.Info.Sender = m.Info.Chat
	m.Info.Sender.Device = 9
	return m
}
func checkPair(t *testing.T, s *session, lid, phone string) {
	t.Helper()
	r := next(t, s, "identity")
	if r["chat"] != lid || r["phone"] != phone {
		t.Fatal("wrong identity mapping")
	}
}

func TestExplicitAlternate(t *testing.T) {
	s := fixture(t)
	m := aliasedMessage()
	s.handle(m)
	if r := next(t, s, "message"); r["chat"] != testLID || r["sender"] != testLID {
		t.Fatal("unverified identity changed")
	}
	m.Info.SenderAlt, _ = chatID(dm)
	m.Info.SenderAlt.Device = 9
	s.handle(m)
	checkPair(t, s, testLID, dm)
	if r := next(t, s, "message"); r["chat"] != dm || r["sender"] != dm {
		t.Fatal("verified identity lost")
	}
	m.Info.SenderAlt = types.EmptyJID
	s.handle(&events.Receipt{MessageSource: m.Info.MessageSource, MessageIDs: []string{"m"}, Type: types.ReceiptTypeDelivered})
	if next(t, s, "receipt")["chat"] != dm {
		t.Fatal("receipt no longer matched")
	}
	s.handle(&events.ChatPresence{MessageSource: m.Info.MessageSource, State: types.ChatPresenceComposing})
	if next(t, s, "typing")["chat"] != dm {
		t.Fatal("typing routed to old alias")
	}
	s.handle(&events.Pin{JID: m.Info.Chat})
	if next(t, s, "pin")["chat"] != dm {
		t.Fatal("pin routed to old alias")
	}
	if _, ok := s.enqueue(request{op: "send", chat: testLID, body: "sample"}); !ok {
		t.Fatal("send rejected")
	}
	q := <-s.requests
	if q.target != dm || q.chat != testLID {
		t.Fatal("lost explicit target or original archive address")
	}
	s.execute(q)
	if next(t, s, "failed")["chat"] != dm {
		t.Fatal("send status went to an obsolete row")
	}
	m.Info.SenderAlt = types.NewJID("999", types.DefaultUserServer)
	s.handle(m)
	if r := next(t, s, "message"); r["chat"] != testLID || r["sender"] != testLID {
		t.Fatal("conflicting aliases redirected a chat")
	}
	if s.targetCurrent(q) {
		t.Fatal("conflicting mapping retained a queued phone target")
	}
}
func TestGroupAndSelfRouting(t *testing.T) {
	s := fixture(t)
	m := aliasedMessage()
	m.Info.Chat, _ = chatID(group)
	m.Info.IsGroup = true
	m.Info.SenderAlt, _ = chatID(dm)
	s.handle(m)
	checkPair(t, s, testLID, dm)
	if r := next(t, s, "message"); r["chat"] != group || r["sender"] != dm {
		t.Fatal("group confused with sender")
	}
	s = fixture(t)
	m = aliasedMessage()
	m.Info.IsFromMe = true
	m.Info.Sender = s.lid
	m.Info.RecipientAlt, _ = chatID(dm)
	s.handle(m)
	checkPair(t, s, testLID, dm)
	checkPair(t, s, s.lid.String(), s.id.String())
	if r := next(t, s, "message"); r["chat"] != dm || r["sender"] != s.id.String() {
		t.Fatal("own sender became recipient")
	}
}

func TestStoreAndHistoryMappings(t *testing.T) {
	s := fixture(t)
	dir := t.TempDir()
	if err := os.Chmod(dir, 0700); err != nil {
		t.Fatal(err)
	}
	db, _, err := openDevice(context.Background(), filepath.Join(dir, "map.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	s.aliases.store = db.LIDMap
	m := aliasedMessage()
	pn, _ := chatID(dm)
	if err = db.LIDMap.PutLIDMapping(s, m.Info.Chat, pn); err != nil {
		t.Fatal(err)
	}
	s.handle(m)
	checkPair(t, s, testLID, dm)
	if r := next(t, s, "message"); r["chat"] != dm || r["sender"] != dm {
		t.Fatal("trusted store mapping ignored")
	}
	s = fixture(t)
	h := &waHistorySync.HistorySync{
		PhoneNumberToLidMappings: []*waHistorySync.PhoneNumberToLIDMapping{
			{LidJID: proto.String("555@lid"), PnJID: proto.String("101@c.us")},
		},
		Conversations: []*waHistorySync.Conversation{{ID: proto.String(testLID)}, {ID: proto.String("556@lid"), PnJID: proto.String("102@s.whatsapp.net")}},
	}
	s.handle(&events.HistorySync{Data: h})
	checkPair(t, s, testLID, dm)
	if next(t, s, "chat")["chat"] != dm {
		t.Fatal("history mapping ignored")
	}
	checkPair(t, s, "556@lid", "102@s.whatsapp.net")
	if next(t, s, "chat")["chat"] != "102@s.whatsapp.net" {
		t.Fatal("per-conversation mapping ignored")
	}
}

func TestReadCompletion(t *testing.T) {
	s := fixture(t)
	s.learn(dm, testLID)
	checkPair(t, s, testLID, dm)
	if _, ok := s.enqueue(request{op: "read", chat: group, body: testLID, id: "m"}); !ok {
		t.Fatal("group read rejected")
	}
	q := <-s.reads
	to, _ := chatID(q.target)
	failed := true
	mark := func(_ context.Context, ids []types.MessageID, at time.Time, chat, from types.JID, extra ...types.ReceiptType) error {
		if len(ids) != 1 || ids[0] != "m" || chat.String() != group || from.String() != dm || at.IsZero() || len(extra) > 0 {
			t.Fatal("wrong receipt target")
		}
		if failed {
			return errors.New("simulated offline failure")
		}
		return nil
	}
	s.confirmRead(s, q, to, mark)
	if len(s.events) != 0 {
		t.Fatal("unsent read reported success")
	}
	failed = false
	s.confirmRead(s, q, to, mark)
	if r := next(t, s, "read_ok"); r["chat"] != group || r["id"] != "m" {
		t.Fatal("read result lost row key")
	}
}
func TestMediaBindingAfterMapping(t *testing.T) {
	s := fixture(t)
	m := aliasedMessage()
	m.Message = uploadMessage(sampleUpload(), "image/jpeg", "photo.jpg")
	s.handle(m)
	old := next(t, s, "message")["media"].(string)
	if _, ok := s.decodeDescriptor(dm, old); ok {
		t.Fatal("unverified cross-chat media")
	}
	m.Info.SenderAlt, _ = chatID(dm)
	s.handle(m)
	checkPair(t, s, testLID, dm)
	current := next(t, s, "message")["media"].(string)
	other := fixture(t)
	if _, ok := other.decodeDescriptor(dm, current); !ok {
		t.Fatal("new media still bound to old address")
	}
	if _, ok := other.decodeDescriptor(dm, old); ok {
		t.Fatal("alias leaked between accounts")
	}
	file := filepath.Join(t.TempDir(), "download")
	if _, ok := s.queueMedia("download", dm, old, file); !ok {
		t.Fatal("matching descriptor rejected")
	}
	q := <-s.transfers
	if q.target != dm || q.media.Chat != testLID {
		t.Fatal("download lost original alias or verified target")
	}
	if _, ok := s.queueMedia("download", "102@s.whatsapp.net", old, file); ok {
		t.Fatal("unrelated descriptor accepted")
	}
	s.learn(testLID, "999@s.whatsapp.net")
	if _, ok := s.queueMedia("download", dm, old, file); ok {
		t.Fatal("conflicting mapping still allowed")
	}
	if err := s.download(s, q, nil); err == nil {
		t.Fatal("queued download survived a conflicting mapping")
	}
}
func TestConcurrentMapping(t *testing.T) {
	s := fixture(t)
	var wg sync.WaitGroup
	for range 32 {
		wg.Go(func() {
			m := aliasedMessage()
			m.Info.SenderAlt, _ = chatID(dm)
			s.handle(m)
		})
	}
	wg.Wait()
	checkPair(t, s, testLID, dm)
	for range 32 {
		if next(t, s, "message")["chat"] != dm {
			t.Fatal("wrong chat under contention")
		}
	}
}
