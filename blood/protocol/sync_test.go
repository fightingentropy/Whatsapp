package main

import (
	"testing"

	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

func TestPhoneReactions(t *testing.T) {
	s := fixture(t)
	reaction := func(author, text string, own bool, stamp int64) *waWeb.Reaction {
		return &waWeb.Reaction{
			Key:  &waCommon.MessageKey{ID: proto.String("reaction-stanza"), FromMe: &own, Participant: &author},
			Text: &text, SenderTimestampMS: &stamp,
		}
	}
	raw := &waWeb.WebMessageInfo{
		Key:              &waCommon.MessageKey{ID: proto.String("target"), FromMe: proto.Bool(true)},
		Status:           waWeb.WebMessageInfo_DELIVERY_ACK.Enum(),
		Message:          &waE2E.Message{Conversation: proto.String("hello")},
		MessageTimestamp: proto.Uint64(1),
		Reactions:        []*waWeb.Reaction{nil, reaction("", "👍", false, 31), reaction("", "❤️", true, 40), reaction("999@s.whatsapp.net", "👍", false, 5), reaction("", "hello", false, 9), reaction("", "👍", false, -1)},
	}
	chat := &waHistorySync.Conversation{ID: proto.String(dm), Messages: []*waHistorySync.HistorySyncMsg{{Message: raw}}}
	history := &events.HistorySync{Data: &waHistorySync.HistorySync{Conversations: []*waHistorySync.Conversation{chat}}}
	s.handle(history)
	next(t, s, "chat")
	if r := next(t, s, "message"); r["status"] != 3 {
		t.Fatal("missing delivery status")
	}
	for _, want := range []struct {
		author, glyph string
		stamp         int64
	}{{dm, "👍", 31}, {me, "❤️", 40}} {
		r := next(t, s, "reaction")
		if r["history"] != true || r["id"] != "target" || r["chat"] != dm || r["sender"] != want.author || r["body"] != want.glyph || r["reaction_ms"] != want.stamp {
			t.Fatal("reaction lost target or timestamp")
		}
	}
	if len(s.events) > 0 {
		t.Fatal("invalid reaction escaped")
	}
	chat.ID = proto.String(group)
	raw.Reactions = []*waWeb.Reaction{reaction("", "🔥", false, 1), reaction("448:7@lid", "🔥", false, 2), reaction("", "", true, 3)}
	s.handle(history)
	next(t, s, "chat")
	next(t, s, "message")
	if r := next(t, s, "reaction"); r["sender"] != "448@lid" || r["chat"] != group || r["reaction_ms"] != int64(2) {
		t.Fatal("group author or chat was not verified")
	}
	if r := next(t, s, "reaction"); r["sender"] != me || r["body"] != "" {
		t.Fatal("lost removal")
	}
	if len(s.events) > 0 {
		t.Fatal("anonymous group reaction was accepted")
	}
	raw.Message = &waE2E.Message{ImageMessage: &waE2E.ImageMessage{ViewOnce: proto.Bool(true)}}
	s.handle(history)
	next(t, s, "chat")
	next(t, s, "message")
	if len(s.events) > 0 {
		t.Fatal("emitted private reaction")
	}
}

func TestPhoneReadDirection(t *testing.T) {
	s := fixture(t)
	jid, _ := chatID(dm)
	receipt := &events.Receipt{
		MessageSource: types.MessageSource{Chat: jid, Sender: s.id, IsFromMe: true},
		MessageIDs:    []string{"first", "second", ""},
	}
	for _, item := range []struct {
		typ  types.ReceiptType
		want string
	}{
		{types.ReceiptTypeReadSelf, "read"},
		{types.ReceiptTypeRead, "read"},
		{types.ReceiptTypePlayedSelf, "played"},
		{types.ReceiptTypePlayed, "played"},
	} {
		receipt.Type = item.typ
		s.handle(receipt)
		for _, id := range []string{"first", "second"} {
			r := next(t, s, "phone_read")
			if r["chat"] != dm || r["id"] != id || r["type"] != item.want {
				t.Fatal("own device receipt had wrong direction")
			}
		}
	}
	receipt.Type = types.ReceiptTypeSender
	s.handle(receipt)
	receipt.Type = types.ReceiptTypeReadSelf
	receipt.Sender = jid
	receipt.IsFromMe = false
	s.handle(receipt)
	if len(s.events) != 0 {
		t.Fatal("peer read-self or sender receipt counted as read")
	}
	receipt.Type = types.ReceiptTypeInactive
	receipt.MessageIDs = []string{"one"}
	s.handle(receipt)
	if r := next(t, s, "receipt"); r["type"] != "" {
		t.Fatal("inactive receipt did not count as delivery")
	}
}

func TestHistoricalDelivery(t *testing.T) {
	if historyDelivery(&waWeb.WebMessageInfo{}, false) != 2 {
		t.Fatal("missing historical status was treated as failure")
	}
	h := &waWeb.WebMessageInfo{Status: waWeb.WebMessageInfo_SERVER_ACK.Enum(), UserReceipt: []*waWeb.UserReceipt{
		{ReceiptTimestamp: proto.Int64(100)},
		{ReadTimestamp: proto.Int64(110)},
	}}
	if historyDelivery(h, false) != 4 || historyDelivery(h, true) != 2 {
		t.Fatal("single recipient should not mark a whole group as read")
	}
	h.Status = waWeb.WebMessageInfo_PLAYED.Enum()
	if historyDelivery(h, true) != 5 || historyDelivery(h, false) != 5 {
		t.Fatal("aggregate phone status lost")
	}
}
