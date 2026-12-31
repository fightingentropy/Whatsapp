package main

import (
	"context"
	"errors"
	"strconv"
	"strings"
	"testing"
	"time"

	"go.mau.fi/whatsmeow/appstate"
	"go.mau.fi/whatsmeow/proto/waSyncAction"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"google.golang.org/protobuf/proto"
)

type chatFixture struct {
	patch appstate.PatchInfo
	group *types.GroupInfo
	users map[types.JID]types.UserInfo
	name  string
	err   error
}

func (f *chatFixture) SendAppState(_ context.Context, patch appstate.PatchInfo) error {
	f.patch = patch
	return f.err
}
func (f *chatFixture) SetGroupName(_ context.Context, to types.JID, name string) error {
	if to.String() != group {
		return errors.New("wrong group")
	}
	f.name = name
	return f.err
}
func (f *chatFixture) GetGroupInfo(_ context.Context, to types.JID) (*types.GroupInfo, error) {
	if to.String() != group {
		return nil, errors.New("wrong group")
	}
	return f.group, f.err
}
func (f *chatFixture) GetUserInfo(_ context.Context, list []types.JID) (map[types.JID]types.UserInfo, error) {
	if len(list) != 1 || list[0].String() != dm {
		return nil, errors.New("wrong account")
	}
	return f.users, f.err
}

func TestChatSettings(t *testing.T) {
	s := fixture(t)
	f := &chatFixture{}
	for _, req := range []request{
		{op: "pin", chat: dm, body: dm, id: "1"},
		{op: "archive", chat: group, body: me, id: "true"},
		{op: "mute", chat: dm, body: me, id: ""},
		{op: "group_name", chat: dm, body: me, id: "Group"},
		{op: "group_name", chat: group, body: me, id: "a\nb"},
		{op: "group_name", chat: group, body: me, id: strings.Repeat("a", 101)},
		{op: "info", chat: group, body: dm},
	} {
		if _, ok := s.enqueue(req); ok {
			t.Fatal("unscoped or invalid action accepted")
		}
	}
	to, _ := chatID(group)
	for _, op := range []string{"pin", "mute", "archive"} {
		for _, value := range []string{"1", "0"} {
			enabled := value == "1"
			q := queue(t, s, request{op: op, chat: group, body: me, id: value})
			s.chatAction(s, q, to, f)
			if len(f.patch.Mutations) == 0 || f.patch.Mutations[0].Index[1] != group {
				t.Fatal("setting applied to wrong chat")
			}
			if op == "archive" && enabled {
				if len(f.patch.Mutations) != 2 || f.patch.Mutations[1].Value.GetPinAction().GetPinned() || next(t, s, "pin")["pinned"] != false {
					t.Fatal("archive did not unpin")
				}
			}
			v := f.patch.Mutations[0].Value
			fields := map[string]string{"pin": "pinned", "archive": "archived", "mute": "muted"}
			r := next(t, s, op)
			if r["chat"] != group || r[fields[op]] != enabled {
				t.Fatal("wrong setting ack")
			}
			if op == "pin" && v.GetPinAction().GetPinned() != enabled || op == "mute" && v.GetMuteAction().GetMuted() != enabled || op == "archive" && v.GetArchiveChatAction().GetArchived() != enabled {
				t.Fatal("wrong patch")
			}
			f.err = errors.New("fixture reject")
			s.chatAction(s, q, to, f)
			if next(t, s, "op_failed")["type"] != op {
				t.Fatal("failed action acknowledged")
			}
			f.err = nil
		}
	}
	q := queue(t, s, request{op: "group_name", chat: group, body: me, id: "Friends"})
	s.chatAction(s, q, to, f)
	if next(t, s, "group_name")["name"] != "Friends" || f.name != "Friends" {
		t.Fatal("wrong group rename")
	}
	s.handle(&events.GroupInfo{JID: to, Name: &types.GroupName{Name: "Changed"}})
	if next(t, s, "group_name")["name"] != "Changed" {
		t.Fatal("missed synced rename")
	}
	s.handle(&events.Mute{JID: to, Action: &waSyncAction.MuteAction{Muted: proto.Bool(true), MuteEndTimestamp: proto.Int64(-1)}})
	if next(t, s, "mute")["muted"] != true {
		t.Fatal("missed mute")
	}
	s.handle(&events.Mute{JID: to, Action: &waSyncAction.MuteAction{Muted: proto.Bool(true), MuteEndTimestamp: proto.Int64(1)}})
	if next(t, s, "mute")["muted"] != false {
		t.Fatal("restored expired mute")
	}
}

func TestChatDetails(t *testing.T) {
	s := fixture(t)
	person, _ := chatID(dm)
	to, _ := chatID(group)
	f := &chatFixture{
		users: map[types.JID]types.UserInfo{person: {Status: "About"}},
		group: &types.GroupInfo{
			JID: to, GroupName: types.GroupName{Name: "Project"}, GroupTopic: types.GroupTopic{Topic: "Description"},
			Participants: []types.GroupParticipant{{JID: person, DisplayName: "Sample\nname", IsAdmin: true}, {JID: s.id}},
		},
	}
	ask := func(chat types.JID, expected string) record {
		q := queue(t, s, request{op: "info", chat: chat.String(), body: me})
		s.chatAction(s, q, chat, f)
		return next(t, s, expected)
	}
	if r := ask(person, "info"); r["body"] != "About" || r["chat"] != dm {
		t.Fatal("missed contact details")
	}
	if r := ask(to, "info"); r["name"] != "Project" || r["body"] != "Description" || r["members"] != "Sample name · Admin\n+100" || r["count"] != 2 {
		t.Fatal("missed group details")
	}
	f.group.JID = person
	ask(to, "op_failed")
	f.users = nil
	ask(person, "op_failed")
}

func TestMuteExpiry(t *testing.T) {
	s := fixture(t)
	f := &chatFixture{}
	expires := time.Now().Add(time.Hour).Unix()
	to, _ := chatID(group)
	q := queue(t, s, request{op: "mute", chat: group, body: me, id: "until:" + strconv.FormatInt(expires, 10)})
	s.chatAction(s, q, to, f)
	action := f.patch.Mutations[0].Value.GetMuteAction()
	if !action.GetMuted() || action.GetMuteEndTimestamp() != expires*1000 {
		t.Fatal("wrong patch expiry")
	}
	if next(t, s, "mute")["muted_until"] != expires {
		t.Fatal("missing mute expiry")
	}
	s.handle(&events.Mute{JID: to, Action: action})
	if next(t, s, "mute")["muted_until"] != expires {
		t.Fatal("wrong synced expiry")
	}
	for _, id := range []string{"until:0", "until:00001", "until:999999999999999", "until:never", "2"} {
		if _, ok := s.enqueue(request{op: "mute", chat: group, body: me, id: id}); ok {
			t.Fatal("invalid mute admitted")
		}
	}
}
