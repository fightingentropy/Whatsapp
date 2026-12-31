package main

import (
	"context"
	"errors"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

func TestFetchEarlierHistory(t *testing.T) {
	s := fixture(t)
	for _, raw := range []string{
		`["101@s.whatsapp.net","0","120"]`,
		`["100@s.whatsapp.net","0","0"]`,
		`["100@s.whatsapp.net","2","1000"]`,
		`["100@s.whatsapp.net","1","99999999999999"]`,
		`["100@s.whatsapp.net","1",1000]`,
		`["100@s.whatsapp.net","0"]`,
	} {
		if _, ok := s.enqueue(request{op: "older", chat: dm, body: raw, id: "anchor"}); ok {
			t.Fatal("accepted invalid history cursor")
		}
	}
	q := queue(t, s, request{op: "older", chat: group, body: `["100@s.whatsapp.net","1","1000"]`, id: "anchor"})
	to, _ := chatID(group)
	reject := false
	send := func(_ context.Context, m *waE2E.Message) (whatsmeow.SendResponse, error) {
		if reject {
			return whatsmeow.SendResponse{}, errors.New("offline")
		}
		sync := m.GetProtocolMessage().GetPeerDataOperationRequestMessage().GetHistorySyncOnDemandRequest()
		if sync.GetChatJID() != group || sync.GetOldestMsgID() != "anchor" || !sync.GetOldestMsgFromMe() || sync.GetOldestMsgTimestampMS() != 1000 || sync.GetOnDemandMsgCount() != 50 {
			t.Fatal("wrong phone cursor")
		}
		return whatsmeow.SendResponse{}, nil
	}
	s.fetchOlder(s, q, to, send)
	if next(t, s, "older_requested")["id"] != "anchor" {
		t.Fatal("missing history ack")
	}
	reject = true
	s.fetchOlder(s, q, to, send)
	if next(t, s, "op_failed")["type"] != "older" {
		t.Fatal("failure lost")
	}
}

func TestEarlierChunkLeavesInboxStateAlone(t *testing.T) {
	s := fixture(t)
	conversation := &waHistorySync.Conversation{
		ID: proto.String(dm), Archived: proto.Bool(true), Pinned: proto.Uint32(1), UnreadCount: proto.Uint32(42),
		Messages: []*waHistorySync.HistorySyncMsg{
			nil,
			{Message: &waWeb.WebMessageInfo{MessageTimestamp: proto.Uint64(uint64(time.Now().Unix())), Message: &waE2E.Message{Conversation: proto.String("Earlier")}, Key: &waCommon.MessageKey{ID: proto.String("before")}}},
		},
	}
	s.handle(&events.HistorySync{Data: &waHistorySync.HistorySync{
		SyncType:      waHistorySync.HistorySync_ON_DEMAND.Enum(),
		Conversations: []*waHistorySync.Conversation{conversation},
	}})
	if r := next(t, s, "message"); r["chat"] != dm || r["history"] != true || r["id"] != "before" {
		t.Fatal("missing older message")
	}
	if r := next(t, s, "older"); r["chat"] != dm || r["count"] != 1 {
		t.Fatal("miscounted old rows")
	}
	if len(s.events) != 0 {
		t.Fatal("mutated inbox metadata")
	}
}

func TestUnlinkIsScopedAndExplicit(t *testing.T) {
	s := fixture(t)
	for _, q := range []request{
		{op: "unlink", chat: dm, body: me, id: "unlink"},
		{op: "unlink", chat: me, body: dm, id: "unlink"},
		{op: "unlink", chat: me, body: me, id: ""},
	} {
		if _, ok := s.enqueue(q); ok {
			t.Fatal("unscoped unlink")
		}
	}
	req := request{op: "unlink", chat: me, body: me, id: "unlink"}
	q := queue(t, s, req)
	if _, ok := s.enqueue(req); ok {
		t.Fatal("accepted concurrent unlink")
	}
	if _, ok := s.enqueue(request{op: "send", chat: dm, body: "no"}); ok {
		t.Fatal("sent during unlink")
	}
	s.unlink(s, q, func(context.Context) error { return errors.New("temporary") })
	if r := next(t, s, "op_failed"); r["type"] != "unlink" || s.online.Load() == nil {
		t.Fatal("failed logout removed account")
	}
	q = queue(t, s, req)
	s.handle(&events.Disconnected{})
	next(t, s, "disconnected")
	s.connect(true)
	next(t, s, "connected")
	s.unlink(s, q, nil)
	next(t, s, "op_failed")
	q = queue(t, s, req)
	s.unlink(s, q, func(context.Context) error { return nil })
	next(t, s, "loggedout")
	if s.online.Load() != nil || s.Err() == nil {
		t.Fatal("account remained active")
	}
}
