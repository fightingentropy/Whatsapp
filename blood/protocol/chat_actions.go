package main

import (
	"context"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/appstate"
	"go.mau.fi/whatsmeow/types"
)

// Existing clients encode unmute as 0 and indefinite mute as 1.
// Timed requests carry the absolute Unix expiry, including time spent queued.
func muteSettings(id string) (bool, *int64, bool) {
	if id == "0" || id == "1" {
		return id == "1", nil, true
	}
	raw, ok := strings.CutPrefix(id, "until:")
	end, err := strconv.ParseInt(raw, 10, 64)
	if !ok || err != nil || strconv.FormatInt(end, 10) != raw || end <= time.Now().Unix() || end > 253402300799 {
		return false, nil, false
	}
	ms := end * 1000
	return true, &ms, true
}

func (q request) validChatAction(to types.JID) bool {
	if q.body == "" || q.body != q.account() {
		return false
	}
	switch q.op {
	case "info":
		return q.id == ""
	case "group_name":
		return to.Server == types.GroupServer && strings.TrimSpace(q.id) != "" && utf8.ValidString(q.id) && utf8.RuneCountInString(q.id) <= 100 && strings.IndexFunc(q.id, unicode.IsControl) < 0
	case "mute":
		_, _, ok := muteSettings(q.id)
		return ok
	case "archive", "pin":
		return q.id == "0" || q.id == "1"
	}
	return false
}

type chatAPI interface {
	SendAppState(context.Context, appstate.PatchInfo) error
	GetGroupInfo(context.Context, types.JID) (*types.GroupInfo, error)
	GetUserInfo(context.Context, []types.JID) (map[types.JID]types.UserInfo, error)
	SetGroupName(context.Context, types.JID, string) error
}

var _ chatAPI = (*whatsmeow.Client)(nil)

func (s *session) chatAction(ctx context.Context, q request, to types.JID, api chatAPI) {
	enabled := q.id == "1"
	r := record{"kind": q.op, "chat": q.chat}
	var err error
	switch q.op {
	case "info":
		if !s.describeChat(ctx, to, api, r) {
			s.post(q.failure())
			return
		}
	case "group_name":
		err = api.SetGroupName(ctx, to, q.id)
		r["name"] = q.id
	case "pin":
		err = api.SendAppState(ctx, appstate.BuildPin(to, enabled))
		r["pinned"] = enabled
	case "mute":
		enabled, end, ok := muteSettings(q.id)
		if !ok {
			s.post(q.failure())
			return
		}
		err = api.SendAppState(ctx, appstate.BuildMuteAbs(to, enabled, end))
		if end != nil {
			r["muted_until"] = *end / 1000
		}
		r["muted"] = enabled
	case "archive":
		err = api.SendAppState(ctx, appstate.BuildArchive(to, enabled, time.Time{}, nil))
		r["archived"] = enabled
	}
	if err != nil || s.online.Load() != q.connection || !s.targetCurrent(q) || ctx.Err() != nil {
		s.post(q.failure())
		return
	}
	if q.op == "archive" && enabled {
		s.post(record{"kind": "pin", "chat": q.chat, "pinned": false})
	}
	s.post(r)
}

func (s *session) contactName(ctx context.Context, jid types.JID) string {
	if s.client == nil || s.client.Store == nil || s.client.Store.Contacts == nil {
		return ""
	}
	c, err := s.client.Store.Contacts.GetContact(ctx, jid)
	if err == nil {
		for _, value := range []string{c.FullName, c.FirstName, c.PushName, c.BusinessName, c.RedactedPhone} {
			if value != "" {
				return value
			}
		}
	}
	return ""
}

func (s *session) describeChat(ctx context.Context, to types.JID, api chatAPI, r record) bool {
	if to.Server != types.GroupServer {
		users, err := api.GetUserInfo(ctx, []types.JID{to})
		user, ok := users[to]
		if err != nil || !ok {
			return false
		}
		name := s.contactName(ctx, to)
		if name == "" && user.VerifiedName != nil {
			name = user.VerifiedName.Details.GetVerifiedName()
		}
		r["name"] = name
		r["body"] = user.Status
		return true
	}
	info, err := api.GetGroupInfo(ctx, to)
	if err != nil || info == nil || info.JID != to {
		return false
	}
	r["name"] = info.Name
	if !info.TopicDeleted {
		r["body"] = info.Topic
	}
	r["count"] = max(info.ParticipantCount, len(info.Participants))
	var list strings.Builder
	for _, p := range info.Participants {
		if ctx.Err() != nil {
			return false
		}
		if list.Len() > 256<<10 {
			list.WriteString("\n…")
			break
		}
		jid := p.JID.ToNonAD()
		if jid.IsEmpty() {
			continue
		}
		name := p.DisplayName
		if name == "" {
			name = s.contactName(ctx, jid)
		}
		if name == "" && !p.PhoneNumber.IsEmpty() {
			name = s.contactName(ctx, p.PhoneNumber.ToNonAD())
		}
		if name == "" {
			if jid.Server == types.DefaultUserServer {
				name = "+" + jid.User
			} else {
				name = jid.String()
			}
		}
		if list.Len() > 0 {
			list.WriteByte('\n')
		}
		list.WriteString(strings.Join(strings.Fields(name), " "))
		if p.IsSuperAdmin || p.IsAdmin {
			list.WriteString(" · Admin")
		}
	}
	r["members"] = list.String()
	return true
}
