package main

import (
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

// An aggregate phone status applies to our historical send. One member
// reading a group message does not mean the entire group read it.
func historyDelivery(raw *waWeb.WebMessageInfo, group bool) int {
	level := 2
	if raw != nil && raw.Status != nil {
		switch raw.GetStatus() {
		case waWeb.WebMessageInfo_ERROR:
			level = 6
		case waWeb.WebMessageInfo_DELIVERY_ACK:
			level = 3
		case waWeb.WebMessageInfo_READ:
			level = 4
		case waWeb.WebMessageInfo_PLAYED:
			level = 5
		}
	}
	if !group {
		for _, receipt := range raw.GetUserReceipt() {
			if receipt.GetPlayedTimestamp() > 0 {
				return 5
			} else if receipt.GetReadTimestamp() > 0 && (level < 4 || level == 6) {
				level = 4
			} else if receipt.GetReceiptTimestamp() > 0 && (level < 3 || level == 6) {
				level = 3
			}
		}
	}
	return level
}

// These are snapshots embedded in a target message, not standalone
// reactions. The reaction's own stanza ID must never replace the target.
func (s *session) historyReactions(c *whatsmeow.Client, m *events.Message) {
	if m.IsViewOnce || m.IsViewOnceV2 || m.IsViewOnceV2Extension || viewOnce(m.Message) || disappearing(m) {
		return
	}
	chat := m.Info.Chat.ToNonAD().String()
	account := c.Store.GetJID().ToNonAD().String()
	for _, reaction := range m.SourceWebMsg.GetReactions() {
		if s.Err() != nil {
			return
		}
		key := reaction.GetKey()
		if key == nil || reaction.Text == nil || !validReaction(reaction.GetText()) || reaction.GetSenderTimestampMS() < 0 {
			continue
		}
		if remote := phoneAddress(key.GetRemoteJID()); remote != "" && s.canonical(remote) != s.canonical(chat) {
			continue
		}
		sender := account
		if !key.GetFromMe() {
			sender = chat
			if raw := key.GetParticipant(); raw != "" {
				jid, err := types.ParseJID(phoneAddress(raw))
				if err != nil {
					continue
				}
				sender = jid.ToNonAD().String()
			}
			author, ok := chatID(sender)
			if !ok || author.Server == types.GroupServer || s.canonical(sender) == account || (!m.Info.IsGroup && s.canonical(sender) != s.canonical(chat)) {
				continue
			}
		}
		s.post(record{"kind": "reaction", "history": true, "chat": chat, "id": m.Info.ID, "own": key.GetFromMe(), "sender": sender,
			"body": reaction.GetText(), "reaction_ms": reaction.GetSenderTimestampMS()})
	}
}

func (s *session) receipt(c *whatsmeow.Client, e *events.Receipt) {
	chat := e.Chat.ToNonAD().String()
	if _, ok := chatID(chat); !ok {
		return
	}
	s.observe(e.MessageSource)
	account := c.Store.GetJID().ToNonAD().String()
	sender := s.canonical(e.Sender.ToNonAD().String())
	kind, t := "receipt", e.Type
	if e.IsFromMe || sender == account {
		if !e.Sender.IsEmpty() && sender != account {
			return
		}
		// A read on another linked device names incoming messages.
		// It must not advance outgoing ticks or clear later arrivals.
		switch t {
		case types.ReceiptTypeReadSelf, types.ReceiptTypeRead:
			kind, t = "phone_read", types.ReceiptTypeRead
		case types.ReceiptTypePlayedSelf, types.ReceiptTypePlayed:
			kind, t = "phone_read", types.ReceiptTypePlayed
		case types.ReceiptTypeSender:
			if s.canonical(chat) != account {
				return
			}
			t = types.ReceiptTypeRead
		default:
			return
		}
	} else {
		switch t {
		case types.ReceiptTypeRead, types.ReceiptTypePlayed, types.ReceiptTypeDelivered:
		case types.ReceiptTypeInactive:
			t = types.ReceiptTypeDelivered
		default:
			return
		}
	}
	for _, id := range e.MessageIDs {
		if s.Err() != nil {
			return
		}
		if validID(id) {
			s.post(record{"kind": kind, "chat": chat, "id": id, "type": string(t)})
		}
	}
}
