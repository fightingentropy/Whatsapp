package main

import (
	"context"
	"errors"
	"sync"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

func timerEvent(seconds uint32, epoch int64) *events.Message {
	return incoming("", &waE2E.Message{ProtocolMessage: &waE2E.ProtocolMessage{
		Type:                waE2E.ProtocolMessage_EPHEMERAL_SETTING.Enum(),
		EphemeralExpiration: &seconds, EphemeralSettingTimestamp: &epoch,
	}})
}

func TestTimerRestorationAndControls(t *testing.T) {
	s := fixture(t)
	restore := request{op: "timer", chat: dm, body: me, id: "86400:30"}
	if _, ok := s.enqueue(restore); !ok || len(s.events) != 0 || len(s.requests) != 0 {
		t.Fatal("restoring a timer attempted external work")
	}
	for _, invalid := range []request{
		{op: "timer", chat: dm, body: dm, id: "0:40"},
		{op: "timer", chat: dm, body: me, id: "0:-1"},
		{op: "timer", chat: dm, body: me, id: "0"},
		{op: "timer", chat: dm, body: me, id: "0:7:3"},
		{op: "timer", chat: dm, body: me, id: "2147483648:40"},
	} {
		if _, ok := s.enqueue(invalid); ok {
			t.Fatal("restored malformed or unrelated timer")
		}
	}
	s.handle(timerEvent(0, 20))
	s.handle(timerEvent(0, 40))
	if r := next(t, s, "timer"); r["epoch"] != int64(40) || r["seconds"] != uint32(0) || r["chat"] != dm {
		t.Fatal("keyless setting lost or rolled back")
	}
	s.handle(timerEvent(86400, 29))
	if _, ok := s.enqueue(restore); !ok {
		t.Fatal("stale snapshot should have been ignored")
	}
	s.handle(&events.HistorySync{Data: &waHistorySync.HistorySync{Conversations: []*waHistorySync.Conversation{
		{ID: proto.String(dm), EphemeralExpiration: proto.Uint32(604800), EphemeralSettingTimestamp: proto.Int64(39)},
	}}})
	next(t, s, "chat")
	if setting, ok := s.timer(dm); !ok || setting != (chatTimer{0, 40}) {
		t.Fatal("stale history re-enabled an explicitly disabled timer")
	}
	newer := timerEvent(604800, 41)
	newer.Message.ProtocolMessage.Type = waE2E.ProtocolMessage_EPHEMERAL_SYNC_RESPONSE.Enum()
	s.handle(newer)
	next(t, s, "timer")
	s.handle(&events.HistorySync{Data: &waHistorySync.HistorySync{Conversations: []*waHistorySync.Conversation{
		{ID: proto.String(dm), EphemeralExpiration: proto.Uint32(0), EphemeralSettingTimestamp: proto.Int64(42)},
	}}})
	next(t, s, "timer")
	next(t, s, "chat")
	if setting, ok := s.timer(dm); !ok || setting != (chatTimer{0, 42}) || len(s.events) != 0 {
		t.Fatal("history timer was not applied")
	}
}

func TestTimerHintAndRedaction(t *testing.T) {
	s := fixture(t)
	c := &waE2E.ContextInfo{Expiration: proto.Uint32(86400), IsForwarded: proto.Bool(true), StanzaID: proto.String("quote"), QuotedMessage: &waE2E.Message{Conversation: proto.String("private quote")}}
	message := incoming("photo", &waE2E.Message{ImageMessage: &waE2E.ImageMessage{ContextInfo: c, Caption: proto.String("private caption"), MediaKey: []byte("private key")}})
	check := func() {
		r := next(t, s, "message")
		if r["type"] != "ephemeral" || r["body"] != nil || r["media"] != nil || r["quote"] != nil || r["quote_id"] != nil {
			t.Fatal("private content escaped")
		}
	}
	s.handle(message)
	check()
	c.IsForwarded = nil
	s.message(message, true)
	check()
	if _, ok := s.timer(dm); ok {
		t.Fatal("forwarded or historical payload changed timer")
	}
	s.handle(message)
	next(t, s, "timer")
	check()
	s.handle(timerEvent(0, 40))
	next(t, s, "timer")
	s.handle(message)
	check()
	if value, ok := s.timer(dm); !ok || value.seconds != 0 {
		t.Fatal("payload hint overrode explicit off")
	}
}

func TestPrepareTimedMessage(t *testing.T) {
	s := fixture(t)
	s.handle(timerEvent(86400, 30))
	next(t, s, "timer")
	q := queue(t, s, action("reply", dm, dm, "0", "private", "private quote"))
	jid, _ := chatID(dm)
	for _, msg := range []*waE2E.Message{
		{Conversation: proto.String("hello")},
		q.outgoing(jid),
		{ImageMessage: &waE2E.ImageMessage{Caption: proto.String("caption")}},
		{VideoMessage: &waE2E.VideoMessage{}},
		{DocumentMessage: &waE2E.DocumentMessage{}},
		{StickerMessage: &waE2E.StickerMessage{}},
		{AudioMessage: &waE2E.AudioMessage{PTT: proto.Bool(true)}},
	} {
		timed, ok := s.prepareMessage(s, q, jid, msg)
		c := messageContext(msg)
		if !timed || !ok || c.GetExpiration() != 86400 || c.GetEphemeralSettingTimestamp() != 30 || msg.Conversation != nil {
			t.Fatal("timer lost")
		}
		if msg.ImageMessage != nil && msg.ImageMessage.GetCaption() != "caption" || msg.AudioMessage != nil && !msg.AudioMessage.GetPTT() {
			t.Fatal("lost media content")
		}
		if msg.GetExtendedTextMessage().GetText() == "private" && c.GetQuotedMessage().GetConversation() != "private quote" {
			t.Fatal("lost quote")
		}
	}
	if _, ok := s.prepareMessage(s, q, jid, &waE2E.Message{}); ok {
		t.Fatal("allowed an untimed send of an unsupported message type")
	}
	for _, kind := range []string{"sent", "failed"} {
		s.sendAction(s, q, jid, func(_ context.Context, _ types.JID, m *waE2E.Message, _ ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error) {
			if messageContext(m).GetExpiration() != 86400 {
				t.Fatal("wire message missing expiration")
			}
			if kind == "failed" {
				return whatsmeow.SendResponse{}, errors.New("offline")
			}
			return whatsmeow.SendResponse{Timestamp: time.Unix(100, 0)}, nil
		})
		r := next(t, s, kind)
		if r["timed"] != true || r["body"] != nil || r["quote"] != nil {
			t.Fatal("timed content in delivery event")
		}
	}
}

func TestGroupTimerRefresh(t *testing.T) {
	s := fixture(t)
	q := queue(t, s, request{chat: group, op: "send", body: "sample"})
	jid, _ := chatID(group)
	info := &types.GroupInfo{JID: jid, GroupEphemeral: types.GroupEphemeral{IsEphemeral: true, DisappearingTimer: 86400}}
	s.timers.groupInfo = func(context.Context, types.JID) (*types.GroupInfo, error) { return info, nil }
	msg := q.outgoing(jid)
	if timed, ok := s.prepareMessage(s, q, jid, msg); !ok || !timed || msg.GetExtendedTextMessage().GetText() != "sample" || messageContext(msg).GetExpiration() != 86400 {
		t.Fatal("group metadata did not reach plain text")
	}
	info.DisappearingTimer = 0
	if _, ok := s.prepareMessage(s, q, jid, q.outgoing(jid)); ok {
		t.Fatal("incomplete metadata was treated as disabled")
	}
	info.DisappearingTimer = 86400
	s.timers.groupInfo = func(context.Context, types.JID) (*types.GroupInfo, error) {
		s.handle(&events.GroupInfo{JID: jid, Timestamp: time.Unix(100, 0), Ephemeral: &types.GroupEphemeral{IsEphemeral: false}})
		return info, nil
	}
	if timed, ok := s.prepareMessage(s, q, jid, q.outgoing(jid)); !ok || timed {
		t.Fatal("concurrent live setting lost")
	}
	next(t, s, "timer")
	s.timers.groupInfo = func(context.Context, types.JID) (*types.GroupInfo, error) { return nil, errors.New("offline") }
	s.sendAction(s, q, jid, func(context.Context, types.JID, *waE2E.Message, ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error) {
		t.Fatal("sent without verified group setting")
		return whatsmeow.SendResponse{}, nil
	})
	next(t, s, "failed")
	s.timers.groupInfo = func(context.Context, types.JID) (*types.GroupInfo, error) {
		s.disconnect("disconnected")
		s.connect(true)
		return info, nil
	}
	if _, ok := s.prepareMessage(s, q, jid, q.outgoing(jid)); ok {
		t.Fatal("stale connection prepared a group send")
	}
}

func TestTimerAliasMergeAndConcurrency(t *testing.T) {
	s := fixture(t)
	lid := "555@lid"
	var writers sync.WaitGroup
	for i := int64(1); i <= 50; i++ {
		writers.Go(func() {
			s.storeTimer(lid, chatTimer{86400, i}, false, false)
			s.storeTimer(dm, chatTimer{0, i + 1}, false, false)
			s.timer(dm)
		})
	}
	s.learn(lid, dm)
	writers.Wait()
	next(t, s, "identity")
	for _, chat := range []string{dm, lid} {
		if value, ok := s.timer(chat); !ok || value != (chatTimer{0, 51}) {
			t.Fatal("lost latest timer during identity merge")
		}
	}
}

func TestTimerGuardDuringAccountOpen(t *testing.T) {
	s := fixture(t)
	// The UI's archive can be one batch behind the protocol. Saturate the
	// queue to ensure the synchronous outbox check does not wait for a reader.
	for len(s.events) < cap(s.events) {
		s.emit(record{"kind": "fixture"})
	}
	r := request{op: "untimed", chat: dm, body: me, id: "pending"}
	if _, ok := s.enqueue(r); !ok {
		t.Fatal("ordinary direct message not admitted")
	}
	if _, ok := s.enqueue(request{op: "timer", chat: dm, body: me, id: "86400:30"}); !ok {
		t.Fatal("timer failed on full queue")
	}
	if _, ok := s.enqueue(r); ok {
		t.Fatal("unprocessed timer would leak pending content")
	}
	s.storeTimer(dm, chatTimer{0, 31}, true, false)
	r.body = dm
	if _, ok := s.enqueue(r); ok {
		t.Fatal("untimed policy leaked across accounts")
	}
	r.body = me
	r.chat = group
	if _, ok := s.enqueue(r); ok {
		t.Fatal("group timer must be verified remotely")
	}
}

func TestUntrustedGroupTimerControl(t *testing.T) {
	s := fixture(t)
	m := timerEvent(0, 40)
	m.Info.Chat, _ = chatID(group)
	m.Info.IsGroup = true
	s.handle(m)
	if _, ok := s.timer(group); ok || len(s.events) != 0 {
		t.Fatal("a participant changed group policy via a private-chat control")
	}
}
