package main

import (
	"context"
	"strings"
	"sync"
	"time"

	"go.mau.fi/whatsmeow/types"
)

// Only WhatsApp-provided alternate addresses and the linked device's own
// store can establish an alias. Never compare local parts, contacts or names.
type phoneLookup interface {
	GetPNForLID(context.Context, types.JID) (types.JID, error)
}
type identities struct {
	store   phoneLookup
	known   sync.Map // full LID -> full phone JID; "" means conflicting evidence
	publish sync.Mutex
}

func phoneAddress(raw string) string {
	// History sync sometimes uses the legacy c.us phone suffix.
	if user, ok := strings.CutSuffix(raw, "@"+types.LegacyUserServer); ok {
		raw = user + "@" + types.DefaultUserServer
	}
	return raw
}

func identityPair(first, second string) (string, string, bool) {
	a, ok := chatID(phoneAddress(first))
	if !ok {
		return "", "", false
	}
	b, ok := chatID(phoneAddress(second))
	if !ok {
		return "", "", false
	}
	if b.Server == types.HiddenUserServer {
		a, b = b, a
	}
	if a.Server != types.HiddenUserServer || b.Server != types.DefaultUserServer || len(a.User) > 24 || len(b.User) > 24 {
		return "", "", false
	}
	return a.String(), b.String(), true
}

// Resolution never peers into mutable client state, invokes a network
// lookup or acquires publish from a GUI call (the event queue may be full).
func (s *session) canonical(raw string) string {
	if !strings.HasSuffix(raw, "@lid") {
		return raw
	}
	if value, seen := s.aliases.known.Load(raw); seen {
		if phone := value.(string); phone != "" {
			return phone
		}
		return raw
	}
	if c := s.online.Load(); c != nil && c.Store.GetLID().ToNonAD().String() == raw {
		if _, pn, ok := identityPair(raw, c.Store.GetJID().ToNonAD().String()); ok {
			return pn
		}
	}
	if s.aliases.store == nil {
		return raw
	}
	id, ok := chatID(raw)
	if !ok {
		return raw
	}
	pn, err := s.aliases.store.GetPNForLID(s, id)
	if err != nil {
		return raw
	}
	if _, phone, ok := identityPair(raw, pn.ToNonAD().String()); ok {
		return phone
	}
	return raw
}

// Called with publish held. The consumer sees identity before any event
// that uses this mapping, including concurrent send completions.
func (s *session) publishPair(lid, phone string) {
	if value, seen := s.aliases.known.Load(lid); seen {
		if value.(string) != phone {
			s.aliases.known.Store(lid, "")
		}
		return
	}
	s.aliases.known.Store(lid, phone)
	s.timers.merge(lid, phone)
	s.emit(record{"kind": "identity", "chat": lid, "phone": phone})
}

func (s *session) learn(first, second string) {
	lid, phone, ok := identityPair(first, second)
	if !ok {
		return
	}
	s.aliases.publish.Lock()
	defer s.aliases.publish.Unlock()
	if observed := s.canonical(lid); observed != lid && observed != phone {
		// Never move a conversation when two authenticated sources disagree.
		s.aliases.known.Store(lid, "")
		return
	}
	s.publishPair(lid, phone)
}

func (s *session) observe(source types.MessageSource) {
	if !source.SenderAlt.IsEmpty() {
		s.learn(source.Sender.ToNonAD().String(), source.SenderAlt.ToNonAD().String())
	}
	// In an outgoing direct message Sender is us. Only RecipientAlt
	// describes the other end of that conversation.
	if source.IsFromMe && !source.IsGroup && !source.RecipientAlt.IsEmpty() {
		s.learn(source.Chat.ToNonAD().String(), source.RecipientAlt.ToNonAD().String())
	}
}

func (s *session) post(r record) {
	if _, hasChat := r["chat"]; !hasChat {
		s.emit(r)
		return
	}
	s.aliases.publish.Lock()
	defer s.aliases.publish.Unlock()
	if r["kind"] == "sent" || r["kind"] == "failed" {
		// The in-memory outbox is keyed by the original archive address.
		r["destination"] = r["chat"]
		if r["kind"] == "failed" {
			if chat, ok := r["chat"].(string); ok {
				if t, _ := s.timer(chat); t.seconds > 0 {
					r["timed"] = true
				}
			}
		}
	}
	for _, field := range []string{"chat", "sender", "quote_sender"} {
		raw, ok := r[field].(string)
		if !ok {
			continue
		}
		if pn := s.canonical(raw); pn != raw {
			s.publishPair(raw, pn)
			r[field] = pn
		}
	}
	// Bind a new download to the final archive identity, not the transport
	// alias. Nothing from a protocol object is retained in the event queue.
	if media, ok := r["media"].(attachment); ok {
		delete(r, "media")
		attach(r, media)
	}
	s.emit(r)
}

type markRead func(context.Context, []types.MessageID, time.Time, types.JID, types.JID, ...types.ReceiptType) error

func (s *session) confirmRead(ctx context.Context, q request, to types.JID, mark markRead) {
	from, err := types.ParseJID(q.body)
	var extra []types.ReceiptType
	if q.op == "played" {
		extra = []types.ReceiptType{types.ReceiptTypePlayed}
	}
	if err == nil && mark(ctx, []types.MessageID{q.id}, time.Now(), to, from, extra...) == nil {
		s.post(record{"kind": q.op + "_ok", "id": q.id, "chat": q.chat})
	}
}
