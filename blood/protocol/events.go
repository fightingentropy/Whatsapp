package main

import (
	"cmp"
	"slices"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func (s *session) listenQR(codes <-chan whatsmeow.QRChannelItem) {
	defer s.pairing.Store(noQR)
	for {
		select {
		case <-s.Done():
			return
		case item, ok := <-codes:
			if item.Event == whatsmeow.QRChannelSuccess.Event {
				return
			}
			s.state.Lock()
			if !s.id.IsEmpty() || s.Err() != nil {
				s.state.Unlock()
				return
			}
			if !ok || item.Event != whatsmeow.QRChannelEventCode || item.Code == "" {
				s.pairing.Store(noQR)
				s.post(record{"kind": "expired"})
				s.state.Unlock()
				return
			}
			s.pairing.CompareAndSwap(noQR, qrReady)
			// Keep the QR current if the user switches back from phone linking.
			s.post(record{"kind": "qr", "code": item.Code})
			s.state.Unlock()
		}
	}
}

// whatsmeow dispatches Connected after post-login work. History can arrive
// sooner. Always publish the matching account before any of its messages.
// The snapshot only supports ParseWebMessage and GenerateMessageID. Neither
// touches a mutable device store or the network on the main thread.
func (s *session) connect(confirmed bool) *whatsmeow.Client {
	s.state.Lock()
	defer s.state.Unlock()
	if s.Err() != nil {
		return nil
	}
	if c := s.online.Load(); c != nil {
		return c
	}
	if s.id.Server != types.DefaultUserServer || s.id.User == "" || (s.disconnected && !confirmed) {
		return nil
	}
	s.disconnected = false
	id := s.id
	c := &whatsmeow.Client{Store: &store.Device{ID: &id, LID: s.lid}}
	s.online.Store(c)
	s.post(record{"kind": "connected", "chat": id.ToNonAD().String(), "name": s.name})
	return c
}

func (s *session) disconnect(kind string) {
	s.state.Lock()
	defer s.state.Unlock()
	s.disconnected = true
	s.online.Store(nil)
	s.post(record{"kind": kind})
	if kind != "disconnected" {
		s.cancel()
	}
}

func (s *session) handle(v any) {
	if s.Err() != nil {
		return
	}
	switch e := v.(type) {
	case *events.PairSuccess:
		s.state.Lock()
		if s.id.IsEmpty() {
			s.id, s.lid = e.ID, e.LID
			s.pairing.Store(noQR)
		}
		s.state.Unlock()
		return
	case *events.Disconnected:
		s.disconnect("disconnected")
		return
	case *events.LoggedOut:
		s.disconnect("loggedout")
		return
	case events.PermanentDisconnect:
		s.disconnect("error")
		return
	case *events.Picture:
		id := e.JID.ToNonAD()
		s.portraits.invalidate(id, e.Remove)
		if alias, ok := chatID(s.canonical(id.String())); ok && alias != id {
			s.portraits.invalidate(alias, e.Remove)
		}
		return
	case *events.PushNameSetting:
		s.state.Lock()
		s.name = e.Action.GetName()
		s.state.Unlock()
		return
	case *events.Connected, *events.Message, *events.HistorySync, *events.Contact, *events.PushName, *events.ChatPresence, *events.Receipt, *events.Archive, *events.Pin, *events.Mute, *events.GroupInfo:
	default:
		return
	}
	if s.online.Load() == nil && !s.client.IsLoggedIn() {
		return
	}
	_, confirmed := v.(*events.Connected)
	c := s.connect(confirmed)
	if c == nil {
		return
	}
	switch e := v.(type) {
	case *events.Message:
		s.message(e, false)
	case *events.HistorySync:
		s.history(c, e)
	case *events.Contact:
		address := e.JID.ToNonAD().String()
		s.learn(address, e.Action.GetPnJID())
		s.learn(address, e.Action.GetLidJID())
		s.post(record{"kind": "contact", "chat": e.JID.ToNonAD().String(), "name": e.Action.GetFullName()})
	case *events.PushName:
		s.learn(e.JID.ToNonAD().String(), e.JIDAlt.ToNonAD().String())
		s.post(record{"kind": "push", "chat": e.JID.ToNonAD().String(), "name": e.NewPushName})
	case *events.ChatPresence:
		s.observe(e.MessageSource)
		s.post(record{"kind": "typing", "chat": e.Chat.ToNonAD().String(), "typing": e.State == types.ChatPresenceComposing})
	case *events.Receipt:
		s.receipt(c, e)
	case *events.Mute:
		end := e.Action.GetMuteEndTimestamp()
		muted := e.Action.GetMuted() && (end <= 0 || end > time.Now().UnixMilli())
		r := record{"kind": "mute", "chat": e.JID.ToNonAD().String(), "muted": muted}
		if muted && end > 0 {
			r["muted_until"] = end / 1000
		}
		s.post(r)
	case *events.GroupInfo:
		if e.Ephemeral != nil && e.JID.Server == types.GroupServer && e.Ephemeral.IsEphemeral == (e.Ephemeral.DisappearingTimer != 0) {
			if _, ok := chatID(e.JID.String()); ok {
				s.rememberTimer(e.JID.String(), chatTimer{e.Ephemeral.DisappearingTimer, e.Timestamp.Unix()}, true, false)
			}
		}
		if e.Name != nil && e.JID.Server == types.GroupServer {
			s.post(record{"kind": "group_name", "chat": e.JID.ToNonAD().String(), "name": e.Name.Name})
		}
	case *events.Archive:
		s.post(record{"kind": "archive", "chat": e.JID.ToNonAD().String(), "archived": e.Action.GetArchived()})
	case *events.Pin:
		s.post(record{"kind": "pin", "chat": e.JID.ToNonAD().String(), "pinned": e.Action.GetPinned()})
	}
}

func (s *session) history(client *whatsmeow.Client, e *events.HistorySync) {
	// The library updates its SQLite map asynchronously. Read the explicit
	// history mappings first so the first page uses the same identities.
	for _, pair := range e.Data.GetPhoneNumberToLidMappings() {
		if s.Err() != nil {
			return
		}
		s.learn(pair.GetLidJID(), pair.GetPnJID())
	}
	onDemand := e.Data.GetSyncType() == waHistorySync.HistorySync_ON_DEMAND
	for _, c := range e.Data.GetConversations() {
		if s.Err() != nil {
			return
		}
		id, ok := chatID(phoneAddress(c.GetID()))
		if !ok {
			continue
		}
		s.learn(id.String(), c.GetLidJID())
		s.learn(id.String(), c.GetPnJID())
		name := c.GetDisplayName()
		if name == "" {
			name = c.GetName()
		}
		// An older page often omits current metadata. Never let that
		// change the inbox's archive, pin or unread state.
		if !onDemand {
			if c.EphemeralExpiration != nil {
				s.rememberTimer(id.String(), chatTimer{c.GetEphemeralExpiration(), c.GetEphemeralSettingTimestamp()}, false, false)
			}
			s.post(record{"kind": "chat", "chat": id.String(), "name": name, "archived": c.GetArchived(), "pinned": c.GetPinned() != 0, "unread": c.GetUnreadCount()})
		}
		count := 0
		// History may be newest first. A revoke/edit must follow its target.
		list := slices.Clone(c.GetMessages())
		slices.SortStableFunc(list, func(a, b *waHistorySync.HistorySyncMsg) int {
			return cmp.Compare(a.GetMessage().GetMessageTimestamp(), b.GetMessage().GetMessageTimestamp())
		})
		for _, item := range list {
			if s.Err() != nil {
				return
			}
			raw := item.GetMessage()
			if raw == nil || raw.GetMessage() == nil || (raw.GetKey().GetID() == "" && !timerControl(events.UnwrapMessage(raw.GetMessage()).GetProtocolMessage())) {
				continue
			}
			m, err := client.ParseWebMessage(id, raw)
			if err != nil {
				continue
			}
			// ParseWebMessage replaces a protocol edit with its new payload.
			// Restore the routing envelope, including for unwrapped edits.
			if envelope := events.UnwrapMessage(m.RawMessage); envelope.GetProtocolMessage().GetType() == waE2E.ProtocolMessage_MESSAGE_EDIT {
				m.Message = envelope
			}
			if s.message(m, true) {
				s.historyReactions(client, m)
				count++
			}
		}
		if onDemand {
			s.post(record{"kind": "older", "chat": id.String(), "count": count})
		}
	}
}

func viewOnce(p *waE2E.Message) bool {
	return p.GetImageMessage().GetViewOnce() || p.GetVideoMessage().GetViewOnce() ||
		p.GetAudioMessage().GetViewOnce() || p.GetExtendedTextMessage().GetViewOnce() ||
		p.GetViewOnceMessage() != nil || p.GetViewOnceMessageV2() != nil || p.GetViewOnceMessageV2Extension() != nil
}

func disappearing(m *events.Message) bool {
	p := m.Message
	return m.IsEphemeral || m.SourceWebMsg.GetEphemeralDuration() != 0 ||
		m.SourceWebMsg.GetEphemeralExpirationTimestamp() != 0 ||
		p.GetEphemeralMessage() != nil ||
		p.GetExtendedTextMessage().GetContextInfo().GetExpiration() != 0 ||
		p.GetImageMessage().GetContextInfo().GetExpiration() != 0 ||
		p.GetAudioMessage().GetContextInfo().GetExpiration() != 0 ||
		p.GetVideoMessage().GetContextInfo().GetExpiration() != 0 ||
		p.GetStickerMessage().GetContextInfo().GetExpiration() != 0 ||
		p.GetDocumentMessage().GetContextInfo().GetExpiration() != 0
}

func (s *session) message(m *events.Message, history bool) bool {
	if m == nil || m.Message == nil {
		return false
	}
	jid := m.Info.Chat.ToNonAD().String()
	if _, ok := chatID(jid); !ok {
		return false
	}
	s.observe(m.Info.MessageSource)
	if s.observeTimer(jid, m, history) || m.Info.ID == "" {
		return false
	}
	p := m.Message
	r := record{"kind": "message", "chat": jid, "id": m.Info.ID, "sender": m.Info.Sender.ToNonAD().String(),
		"name": m.Info.PushName, "own": m.Info.IsFromMe, "epoch": m.Info.Timestamp.Unix(), "history": history}
	if m.IsViewOnce || m.IsViewOnceV2 || m.IsViewOnceV2Extension || viewOnce(p) {
		r["type"] = "once"
	} else if disappearing(m) {
		r["type"] = "ephemeral"
	} else if q := p.GetProtocolMessage(); q != nil {
		if q.GetKey().GetID() == "" || q.Type == nil {
			return false
		}
		r["id"] = q.GetKey().GetID()
		switch q.GetType() {
		case waE2E.ProtocolMessage_REVOKE:
			r["kind"] = "delete"
		case waE2E.ProtocolMessage_MESSAGE_EDIT:
			t := q.GetEditedMessage()
			if t == nil || viewOnce(t) || disappearing(&events.Message{Message: t}) {
				return false
			}
			r["kind"] = "edit"
			switch {
			case t.Conversation != nil:
				r["body"] = t.GetConversation()
			case t.ExtendedTextMessage != nil:
				r["body"] = t.GetExtendedTextMessage().GetText()
			default:
				return false
			}
		default:
			return false
		}
	} else {
		if m.IsEdit {
			r["kind"] = "edit"
		}
		switch {
		case p.Conversation != nil:
			r["body"] = p.GetConversation()
		case p.ExtendedTextMessage != nil:
			r["body"] = p.GetExtendedTextMessage().GetText()
		case p.ImageMessage != nil:
			r["type"] = "image"
			r["media"] = p.GetImageMessage()
			r["body"] = p.GetImageMessage().GetCaption()
		case p.VideoMessage != nil:
			r["type"] = "video"
			r["media"] = p.GetVideoMessage()
			r["body"] = p.GetVideoMessage().GetCaption()
		case p.AudioMessage != nil:
			r["type"] = "audio"
			r["media"] = p.GetAudioMessage()
		case p.StickerMessage != nil:
			r["type"] = "sticker"
			r["media"] = p.GetStickerMessage()
		case p.DocumentMessage != nil:
			r["type"] = "document"
			r["media"] = p.GetDocumentMessage()
			r["body"] = p.GetDocumentMessage().GetFileName()
			if caption := p.GetDocumentMessage().GetCaption(); caption != "" {
				r["body"] = caption
			}
		case p.ReactionMessage != nil:
			if !validID(p.GetReactionMessage().GetKey().GetID()) || !validReaction(p.GetReactionMessage().GetText()) || p.GetReactionMessage().GetSenderTimestampMS() < 0 {
				return false
			}
			r["kind"] = "reaction"
			r["id"] = p.GetReactionMessage().GetKey().GetID()
			r["body"] = p.GetReactionMessage().GetText()
			r["reaction_ms"] = p.GetReactionMessage().GetSenderTimestampMS()
		default:
			r["type"] = "other"
		}
		if r["kind"] == "message" {
			s.addQuote(r, p)
			var mentions []string
			for _, raw := range messageContext(p).GetMentionedJID() {
				if id, ok := chatID(raw); ok && id.Server != types.GroupServer {
					mentions = append(mentions, s.canonical(raw))
					if len(mentions) >= 256 {
						break
					}
				}
			}
			if len(mentions) > 0 {
				r["mentions"] = mentions
			}
		}
	}
	if history && m.Info.IsFromMe && r["kind"] == "message" {
		r["status"] = historyDelivery(m.SourceWebMsg, m.Info.IsGroup)
	}
	s.post(r)
	return r["kind"] == "message"
}
