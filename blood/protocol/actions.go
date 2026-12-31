package main

import (
	"context"
	"encoding/json"
	"strings"
	"unicode"
	"unicode/utf8"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

// The app looks up a target in its account-specific archive. Freeze both
// addresses before queueing, never look at the currently selected bubble.
type reference struct {
	id, sender, canonical, quote string
	own                          bool
}

func validID(id string) bool {
	return len(id) > 0 && len(id) <= 256 && utf8.ValidString(id) && strings.IndexFunc(id, func(r rune) bool { return unicode.IsControl(r) || unicode.IsSpace(r) }) < 0
}

func validText(body string) bool {
	return len(body) <= 65536 && utf8.ValidString(body) && strings.IndexByte(body, 0) < 0 && strings.TrimSpace(body) != ""
}

func validReaction(text string) bool {
	// Empty removes our reaction. Keep variation selectors, skin tone
	// modifiers and ZWJ sequences intact, but never accept arbitrary text.
	if text == "" {
		return true
	}
	if !utf8.ValidString(text) || len(text) > 96 {
		return false
	}
	symbol := false
	for _, c := range text {
		switch {
		case unicode.Is(unicode.So, c) || unicode.Is(unicode.Sm, c) || c == 0x20e3:
			symbol = true
		case c == 0x200d || c == 0xfe0f || c == 0xfe0e || c >= 0x1f3fb && c <= 0x1f3ff || c >= 0xe0020 && c <= 0xe007f:
		case (c >= '0' && c <= '9' || c == '#' || c == '*') && strings.HasSuffix(text, "\u20e3"):
		default:
			return false
		}
	}
	return symbol
}

// Wire request [account, author, from_me, body, quote]. Require strings in
// every position, including removal, where null must not mean "delete".
func (s *session) bindMessage(q *request, to types.JID) bool {
	return s.bindAction(q, to, false)
}

func (s *session) bindAction(q *request, to types.JID, mediaReply bool) bool {
	if !validID(q.id) || len(q.body) > 800000 || !utf8.ValidString(q.body) {
		return false
	}
	var parts []*string
	if json.Unmarshal([]byte(q.body), &parts) != nil || len(parts) != 5 {
		return false
	}
	for _, part := range parts {
		if part == nil || strings.IndexByte(*part, 0) >= 0 {
			return false
		}
	}
	account := q.account()
	if account == "" || *parts[0] != account || (*parts[2] != "1" && *parts[2] != "0") {
		return false
	}
	ref := reference{id: q.id, sender: *parts[1], own: *parts[2] == "1", quote: *parts[4]}
	if ref.own && ref.sender == "" {
		ref.sender = account
	}
	from, ok := chatID(ref.sender)
	if !ok || from.Server == types.GroupServer {
		return false
	}
	ref.canonical = s.canonical(ref.sender)
	if (ref.canonical == account) != ref.own || (!ref.own && to.Server != types.GroupServer && ref.canonical != q.target) {
		return false
	}
	text := *parts[3]
	if q.op != "reply" && ref.quote != "" {
		return false
	}
	switch q.op {
	case "reply":
		if !validText(ref.quote) || (mediaReply && text != "") || (!mediaReply && !validText(text)) {
			return false
		}
		if !mediaReply {
			q.id = q.connection.GenerateMessageID()
		}
	case "edit":
		if !ref.own || !validText(text) {
			return false
		}
	case "delete":
		if !ref.own || text != "" {
			return false
		}
	case "reaction":
		if !validReaction(text) {
			return false
		}
	default:
		return false
	}
	q.ref = ref
	q.body = text
	return true
}

func (q request) account() string {
	return q.connection.Store.GetJID().ToNonAD().String()
}

func (q request) replyContext() *waE2E.ContextInfo {
	if q.ref.quote == "" {
		return nil
	}
	return &waE2E.ContextInfo{
		StanzaID: proto.String(q.ref.id), Participant: proto.String(q.ref.canonical),
		QuotedMessage: &waE2E.Message{Conversation: proto.String(q.ref.quote)},
	}
}

func (q request) outgoing(to types.JID) *waE2E.Message {
	switch q.op {
	case "send":
		return &waE2E.Message{Conversation: proto.String(q.body)}
	case "reply":
		return &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{
			Text: proto.String(q.body), ContextInfo: q.replyContext(),
		}}
	case "edit":
		return q.connection.BuildEdit(to, q.ref.id, &waE2E.Message{Conversation: proto.String(q.body)})
	case "delete":
		return q.connection.BuildRevoke(to, types.EmptyJID, q.ref.id)
	case "reaction":
		from, ok := chatID(q.ref.canonical)
		if !ok {
			return nil
		}
		message := q.connection.BuildReaction(to, from, q.ref.id, q.body)
		// BuildMessageKey compares bare user strings. A phone number can
		// equal someone else's LID. Never accept the wrong FromMe flag.
		if message.GetReactionMessage().GetKey().GetFromMe() != q.ref.own {
			return nil
		}
		return message
	}
	return nil
}

func (q request) failure() record {
	if q.op == "send" || q.op == "reply" {
		return record{"kind": "failed", "chat": q.chat, "id": q.id, "own": true}
	}
	return record{"kind": "op_failed", "chat": q.chat, "id": q.ref.id, "type": q.op}
}

type sendMessage func(context.Context, types.JID, *waE2E.Message, ...whatsmeow.SendRequestExtra) (whatsmeow.SendResponse, error)

// Never report an edit, revoke or reaction as applied before the transport
// acknowledges it. Only new messages get a pending archive row in advance.
func (s *session) sendAction(ctx context.Context, q request, to types.JID, send sendMessage) {
	message := q.outgoing(to)
	if message == nil || ctx.Err() != nil || s.online.Load() != q.connection || !s.targetCurrent(q) {
		s.post(q.failure())
		return
	}
	newMessage := q.op == "send" || q.op == "reply"
	var extra whatsmeow.SendRequestExtra
	timed := false
	if newMessage {
		var ok bool
		timed, ok = s.prepareMessage(ctx, q, to, message)
		if !ok {
			s.post(q.failure())
			return
		}
		extra.ID = q.id
	}
	resp, err := send(ctx, to, message, extra)
	if err != nil {
		r := q.failure()
		if timed {
			r["timed"] = true
		}
		s.post(r)
		return
	}
	r := record{"chat": q.chat, "sender": q.account(), "own": true, "epoch": resp.Timestamp.Unix(), "body": q.body, "id": q.id}
	if newMessage {
		r["kind"] = "sent"
		if timed {
			delete(r, "body")
			r["timed"] = true
		}
	} else {
		r["kind"] = q.op
		if q.op == "reaction" {
			r["reaction_ms"] = message.GetReactionMessage().GetSenderTimestampMS()
		}
	}
	s.post(r)
}

// Quotes carry only plain text and routing metadata to the archive. Never
// persist a thumbnail, key, nested context or restricted quoted payload.
func (s *session) addQuote(r record, message *waE2E.Message) {
	context := messageContext(message)
	if context == nil || !validID(context.GetStanzaID()) {
		return
	}
	quoted := context.GetQuotedMessage()
	if quoted == nil || viewOnce(quoted) || quoted.GetEphemeralMessage() != nil || disappearing(&events.Message{Message: quoted}) {
		return
	}
	chat, _ := r["chat"].(string)
	if other := context.GetRemoteJID(); other != "" && s.canonical(other) != s.canonical(chat) {
		return
	}
	var excerpt string
	switch {
	case quoted.Conversation != nil:
		excerpt = quoted.GetConversation()
	case quoted.ExtendedTextMessage != nil:
		excerpt = quoted.ExtendedTextMessage.GetText()
	case quoted.ImageMessage != nil:
		excerpt = "Photo"
	case quoted.VideoMessage != nil:
		excerpt = "Video"
	case quoted.AudioMessage != nil:
		excerpt = "Audio"
	case quoted.DocumentMessage != nil:
		excerpt = "Document"
	case quoted.StickerMessage != nil:
		excerpt = "Sticker"
	}
	if !validText(excerpt) {
		return
	}
	if raw := phoneAddress(context.GetParticipant()); raw != "" {
		author, ok := chatID(raw)
		if !ok || author.Server == types.GroupServer {
			return
		}
		if !strings.HasSuffix(chat, "@g.us") && s.canonical(raw) != s.canonical(chat) {
			current := s.online.Load()
			if current == nil || current.Store.GetJID().ToNonAD().String() != s.canonical(raw) {
				return
			}
		}
		r["quote_sender"] = raw
	}
	r["quote_id"] = context.GetStanzaID()
	r["quote"] = excerpt
}
