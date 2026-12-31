package main

import (
	"context"
	"encoding/json"
	"strconv"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
)

// The archive cursor belongs to the selected account and conversation. The
// outgoing request is a primary-device control, never a chat message.
func (q *request) bindHistory() bool {
	if !validID(q.id) || len(q.body) > 512 {
		return false
	}
	var fields []string
	if json.Unmarshal([]byte(q.body), &fields) != nil || len(fields) != 3 || fields[0] != q.account() || (fields[1] != "0" && fields[1] != "1") {
		return false
	}
	when, err := strconv.ParseInt(fields[2], 10, 64)
	if err != nil || when <= 0 || when > time.Now().Add(24*time.Hour).Unix() || strconv.FormatInt(when, 10) != fields[2] {
		return false
	}
	q.ref = reference{id: q.id, own: fields[1] == "1"}
	q.before = when
	q.body = ""
	return true
}

type sendToPhone func(context.Context, *waE2E.Message) (whatsmeow.SendResponse, error)

func (s *session) fetchOlder(ctx context.Context, q request, to types.JID, send sendToPhone) {
	first := types.MessageInfo{
		MessageSource: types.MessageSource{Chat: to, IsGroup: to.Server == types.GroupServer, IsFromMe: q.ref.own},
		ID:            q.id, Timestamp: time.Unix(q.before, 0),
	}
	packet := q.connection.BuildHistorySyncRequest(&first, 50)
	if _, err := send(ctx, packet); err != nil {
		s.post(q.failure())
		return
	}
	// The actual historical rows arrive asynchronously as ON_DEMAND events.
	s.post(record{"kind": "older_requested", "chat": q.chat, "id": q.id})
}

func (s *session) unlink(ctx context.Context, q request, logout func(context.Context) error) {
	if !s.unlinking.Load() || q.connection == nil || q.connection != s.online.Load() || ctx.Err() != nil || q.chat != q.account() || q.body != q.account() || q.id != "unlink" {
		s.unlinking.Store(false)
		s.post(q.failure())
		return
	}
	if err := logout(ctx); err != nil {
		s.unlinking.Store(false)
		s.post(q.failure())
		return
	}
	// Library Logout performs the remote operation, closes the socket and
	// removes only this linked device. The user's archive remains intact.
	s.disconnect("loggedout")
}
