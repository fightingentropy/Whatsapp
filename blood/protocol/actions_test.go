package main

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

const me = "100@s.whatsapp.net"

func action(op, chat, sender, own, body, quote string) request {
	b, _ := json.Marshal([]string{me, sender, own, body, quote})
	return request{op: op, chat: chat, body: string(b), id: "target"}
}

func queue(t *testing.T, s *session, q request) request {
	t.Helper()
	id, ok := s.enqueue(q)
	if !ok {
		t.Fatalf("rejected %s", q.op)
	}
	result := <-s.requests
	if result.id != id {
		t.Fatal("request token inconsistent")
	}
	return result
}

func TestMessageActions(t *testing.T) {
	for _, test := range []struct {
		q    request
		want string
	}{
		{action("reply", group, dm, "0", "café 😀", "Quoted"), "sent"},
		{action("edit", dm, me, "1", "changed", ""), "edit"},
		{action("delete", dm, me, "1", "", ""), "delete"},
		{action("reaction", group, dm, "0", "❤️", ""), "reaction"},
		{action("reaction", dm, me, "1", "", ""), "reaction"},
		{action("reaction", dm, dm, "0", "👨‍👩‍👦", ""), "reaction"},
	} {
		t.Run(test.q.op, func(t *testing.T) {
			s := fixture(t)
			q := queue(t, s, test.q)
			target, _ := chatID(q.target)
			fail := false
			send := func(_ context.Context, to types.JID, msg *waE2E.Message, extra ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error) {
				if len(s.events) != 0 || to.String() != q.chat || len(extra) != 1 || extra[0].ID == "target" {
					t.Fatal("mutated or sent to the wrong recipient before ack")
				}
				switch q.op {
				case "reply":
					e := msg.GetExtendedTextMessage()
					c := e.GetContextInfo()
					if q.id == "" || q.id == "target" || q.id != extra[0].ID || e.GetText() != q.body || c.GetParticipant() != dm || c.GetStanzaID() != "target" || c.GetQuotedMessage().GetConversation() != "Quoted" {
						t.Fatal("reply lost context")
					}
				case "edit":
					m := msg.GetEditedMessage().GetMessage().GetProtocolMessage()
					if m.GetType() != waE2E.ProtocolMessage_MESSAGE_EDIT || m.GetKey().GetID() != "target" || !m.GetKey().GetFromMe() || m.GetEditedMessage().GetConversation() != "changed" {
						t.Fatal("invalid edit")
					}
				case "delete":
					m := msg.GetProtocolMessage()
					if m.GetType() != waE2E.ProtocolMessage_REVOKE || m.GetKey().GetID() != "target" || !m.GetKey().GetFromMe() {
						t.Fatal("invalid revoke")
					}
				case "reaction":
					r := msg.GetReactionMessage()
					if r.GetText() != q.body || r.GetKey().GetID() != "target" || r.GetKey().GetFromMe() != q.ref.own || (q.chat == group && r.GetKey().GetParticipant() != dm) {
						t.Fatal("invalid reaction target")
					}
				}
				if fail {
					return whatsmeow.SendResponse{}, errors.New("fixture failure")
				}
				return whatsmeow.SendResponse{Timestamp: time.Unix(2, 0)}, nil
			}
			s.sendAction(s, q, target, send)
			r := next(t, s, test.want)
			if r["id"] != q.id || r["sender"] != me || r["own"] != true || r["chat"] != q.chat || r["body"] != q.body {
				t.Fatal("ack lost author, row or content")
			}
			fail = true
			s.sendAction(s, q, target, send)
			if test.want == "sent" {
				next(t, s, "failed")
			} else {
				r = next(t, s, "op_failed")
				if r["type"] != q.op || r["id"] != "target" || r["body"] != nil {
					t.Fatal("incorrect failure report")
				}
			}
		})
	}
}

func TestMessageActionAuthorization(t *testing.T) {
	s := fixture(t)
	q := action("edit", dm, me, "1", "new", "")
	for _, raw := range []string{"", "[false]", strings.Replace(q.body, me, dm, 1), strings.Replace(q.body, "\"new\"", "null", 1), strings.Repeat("0", 800001)} {
		qc := q
		qc.body = raw
		if _, ok := s.enqueue(qc); ok {
			t.Fatal("accepted malformed or cross-account request")
		}
	}
	for _, r := range []request{
		action("delete", group, dm, "0", "", ""),
		action("delete", group, dm, "1", "", ""),
		action("reply", dm, "333@lid", "0", "new", "old"),
		action("reply", group, group, "0", "new", "old"),
		action("reply", group, dm, "0", "new", ""),
		action("reaction", group, dm, "0", "not an emoji", ""),
		action("reaction", group, me, "0", "👍", ""),
		action("edit", dm, dm, "0", "new", ""),
		action("edit", dm, me, "1", "\n", ""),
		action("edit", dm, me, "1", "new", "old"),
		action("delete", group, me, "1", "new", ""),
		{op: "edit", chat: dm, body: q.body, id: "x\n"},
	} {
		if _, ok := s.enqueue(r); ok {
			t.Fatalf("accepted invalid %s", r.op)
		}
	}
	for _, r := range []request{
		action("edit", dm, me, "1", "new", ""),
		action("reaction", group, dm, "0", "👍", ""),
	} {
		q = queue(t, s, r)
		s.handle(&events.Disconnected{})
		next(t, s, "disconnected")
		s.connect(true)
		next(t, s, "connected")
		s.execute(q)
		next(t, s, "op_failed")
	}
	s.learn(testLID, dm)
	checkPair(t, s, testLID, dm)
	q = queue(t, s, action("reaction", group, testLID, "0", "👍", ""))
	if q.ref.canonical != dm || !s.targetCurrent(q) {
		t.Fatal("verified participant missing")
	}
	s.learn(testLID, "333@s.whatsapp.net")
	if s.targetCurrent(q) {
		t.Fatal("retained disputed group author")
	}
	s.sendAction(s, q, types.NewJID("200-300", types.GroupServer), nil)
	next(t, s, "op_failed")
	// A user with a phone number equal to our LID cannot be misclassified
	// as an own-message reaction by the library.
	q = queue(t, s, action("reaction", group, "321@s.whatsapp.net", "0", "👍", ""))
	s.sendAction(s, q, types.NewJID("200-300", types.GroupServer), nil)
	next(t, s, "op_failed")
}

func TestQuoteMetadata(t *testing.T) {
	s := fixture(t)
	quote := &waE2E.ContextInfo{StanzaID: proto.String("target"), Participant: proto.String(dm), QuotedMessage: &waE2E.Message{Conversation: proto.String("public")}}
	body := &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{Text: proto.String("reply"), ContextInfo: quote}}
	s.handle(incoming("r", body))
	r := next(t, s, "message")
	if r["quote_sender"] != dm || r["quote_id"] != "target" || r["quote"] != "public" {
		t.Fatal("text reply missed quote")
	}
	media := &waE2E.Message{VideoMessage: &waE2E.VideoMessage{ContextInfo: quote}}
	s.handle(incoming("m", media))
	if next(t, s, "message")["quote"] != "public" {
		t.Fatal("media reply missed quote")
	}
	checkHidden := func() {
		t.Helper()
		s.handle(incoming("r", body))
		r := next(t, s, "message")
		if r["quote"] != nil || r["quote_id"] != nil || r["quote_sender"] != nil || r["media"] != nil {
			t.Fatal("retained restricted quote")
		}
	}
	quote.RemoteJID = proto.String(group)
	checkHidden()
	quote.RemoteJID = nil
	quote.Participant = proto.String("111@s.whatsapp.net")
	checkHidden()
	quote.Participant = proto.String(dm)
	quote.QuotedMessage = &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{Text: proto.String("private"), ContextInfo: &waE2E.ContextInfo{Expiration: proto.Uint32(500)}}}
	checkHidden()
	quote.QuotedMessage = &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Caption: proto.String("private"), ViewOnce: proto.Bool(true)}}
	checkHidden()
}

func TestPlayedReceipt(t *testing.T) {
	s := fixture(t)
	q := queue(t, s, request{op: "played", chat: group, body: dm, id: "voice"})
	to, _ := chatID(group)
	s.confirmRead(s, q, to, func(_ context.Context, ids []string, _ time.Time, target, sender types.JID, extra ...types.ReceiptType) error {
		if len(ids) != 1 || ids[0] != "voice" || target != to || sender.String() != dm || len(extra) != 1 || extra[0] != types.ReceiptTypePlayed {
			t.Fatal("misrouted voice receipt")
		}
		return nil
	})
	if next(t, s, "played_ok")["id"] != "voice" {
		t.Fatal("missing played ack")
	}
}
