package main

import (
	"context"
	"math"
	"strconv"
	"strings"
	"sync"

	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

// An explicit zero is a setting. A missing setting is not evidence that a
// previously learned expiration was turned off.
type chatTimer struct {
	seconds uint32
	epoch   int64
}

type chatTimers struct {
	mu        sync.Mutex
	known     map[string]chatTimer
	groupInfo func(context.Context, types.JID) (*types.GroupInfo, error)
}

func (t *chatTimers) merge(lid, phone string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	if from, ok := t.known[lid]; ok {
		if old, found := t.known[phone]; !found || from.epoch > old.epoch {
			t.known[phone] = from
		}
		delete(t.known, lid)
	}
}

func (s *session) timer(chat string) (chatTimer, bool) {
	s.timers.mu.Lock()
	defer s.timers.mu.Unlock()
	t, ok := s.timers.known[s.canonical(chat)]
	return t, ok
}

func (s *session) storeTimer(chat string, setting chatTimer, replaceEqual, hint bool) bool {
	if setting.epoch < 0 || setting.seconds > math.MaxInt32 {
		return false
	}
	s.timers.mu.Lock()
	defer s.timers.mu.Unlock()
	chat = s.canonical(chat)
	if previous, found := s.timers.known[chat]; found {
		if hint || previous == setting || previous.epoch > setting.epoch || (!replaceEqual && previous.epoch == setting.epoch) {
			return false
		}
	}
	if s.timers.known == nil {
		s.timers.known = make(map[string]chatTimer)
	}
	s.timers.known[chat] = setting
	return true
}

// Restoration runs synchronously at account open, with no network calls,
// event delivery or bounded send queue. A newer live update always wins.
func (s *session) restoreTimer(q request) bool {
	if q.body == "" || q.body != q.account() || len(q.id) > 30 {
		return false
	}
	duration, epoch, found := strings.Cut(q.id, ":")
	seconds, err := strconv.ParseUint(duration, 10, 31)
	at, errAt := strconv.ParseUint(epoch, 10, 63)
	if !found || err != nil || errAt != nil {
		return false
	}
	s.storeTimer(q.chat, chatTimer{uint32(seconds), int64(at)}, false, false)
	return true
}

func (s *session) rememberTimer(chat string, setting chatTimer, live, hint bool) {
	// Keep identity merges and timer events in the same order as storage.
	// Never hold timers.mu while waiting for the event queue to drain.
	s.aliases.publish.Lock()
	defer s.aliases.publish.Unlock()
	if pn := s.canonical(chat); pn != chat {
		s.publishPair(chat, pn)
		chat = pn
	}
	if s.storeTimer(chat, setting, live, hint) {
		s.emit(record{"kind": "timer", "chat": chat, "seconds": setting.seconds, "epoch": setting.epoch})
	}
}

func timerControl(p *waE2E.ProtocolMessage) bool {
	return p.GetType() == waE2E.ProtocolMessage_EPHEMERAL_SETTING || p.GetType() == waE2E.ProtocolMessage_EPHEMERAL_SYNC_RESPONSE
}

func (s *session) observeTimer(chat string, m *events.Message, history bool) bool {
	if p := m.Message.GetProtocolMessage(); timerControl(p) {
		// Group policy comes from server metadata and GroupInfo notifications,
		// never an individual participant's private-chat control message.
		if m.Info.Chat.Server != types.GroupServer && p.EphemeralExpiration != nil {
			at := m.Info.Timestamp.Unix()
			if p.EphemeralSettingTimestamp != nil {
				at = p.GetEphemeralSettingTimestamp()
			}
			s.rememberTimer(chat, chatTimer{p.GetEphemeralExpiration(), at}, !history, false)
		}
		return true
	}
	// Use only a received, non-forwarded direct message as a hint, and
	// never let a hint disable or override an explicit chat setting.
	if history || m.Info.IsFromMe || m.Info.Chat.Server == types.GroupServer || m.IsEdit {
		return false
	}
	c := messageContext(m.Message)
	// Only standard durations are credible as indirect hints.
	sec := c.GetExpiration()
	if (sec == 86400 || sec == 7*86400 || sec == 90*86400) && !c.GetIsForwarded() && c.GetForwardingScore() == 0 {
		s.rememberTimer(chat, chatTimer{c.GetExpiration(), 0}, false, true)
	}
	return false
}

func contextField(p *waE2E.Message) **waE2E.ContextInfo {
	switch {
	case p == nil:
		return nil
	case p.ExtendedTextMessage != nil:
		return &p.ExtendedTextMessage.ContextInfo
	case p.ImageMessage != nil:
		return &p.ImageMessage.ContextInfo
	case p.VideoMessage != nil:
		return &p.VideoMessage.ContextInfo
	case p.AudioMessage != nil:
		return &p.AudioMessage.ContextInfo
	case p.DocumentMessage != nil:
		return &p.DocumentMessage.ContextInfo
	case p.StickerMessage != nil:
		return &p.StickerMessage.ContextInfo
	default:
		return nil
	}
}

func messageContext(p *waE2E.Message) *waE2E.ContextInfo {
	if field := contextField(p); field != nil {
		return *field
	}
	return nil
}

// Apply the destination's setting at the last possible point, preserving
// quote, caption, voice-note and media fields on the outgoing payload.
func (s *session) prepareMessage(ctx context.Context, q request, to types.JID, msg *waE2E.Message) (timed, ok bool) {
	if msg == nil || q.target != to.String() || q.connection == nil || s.online.Load() != q.connection || ctx.Err() != nil {
		return false, false
	}
	setting, known := s.timer(q.chat)
	if to.Server == types.GroupServer {
		// The routing cache is incomplete. Fail closed if the full group
		// setting is unavailable or if this login changed during the call.
		if s.timers.groupInfo == nil {
			return false, false
		}
		info, err := s.timers.groupInfo(ctx, to)
		if err != nil || info == nil || info.JID != to || (info.IsEphemeral != (info.DisappearingTimer > 0)) || info.DisappearingTimer > math.MaxInt32 {
			return false, false
		}
		current, found := s.timer(q.chat)
		if current != setting || found != known {
			setting = current
		} else {
			setting = chatTimer{seconds: info.DisappearingTimer}
		}
	}
	if ctx.Err() != nil || s.online.Load() != q.connection || !s.targetCurrent(q) {
		return false, false
	}
	if setting.seconds == 0 {
		return false, true
	}
	if msg.Conversation != nil {
		msg.ExtendedTextMessage = &waE2E.ExtendedTextMessage{Text: msg.Conversation}
		msg.Conversation = nil
	}
	field := contextField(msg)
	if field == nil {
		return true, false
	}
	if *field == nil {
		*field = &waE2E.ContextInfo{}
	}
	(*field).Expiration = proto.Uint32(setting.seconds)
	if setting.epoch > 0 {
		(*field).EphemeralSettingTimestamp = proto.Int64(setting.epoch)
	}
	return true, true
}
