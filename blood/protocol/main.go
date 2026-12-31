// Package main exposes only the whatsmeow transport to the Blood application.
// The UI, archive, preferences and outgoing draft policy live in Blood.
package main

// #include <stdlib.h>
import "C"

import (
	"context"
	"encoding/json"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"sync"
	"sync/atomic"
	"time"

	_ "github.com/mattn/go-sqlite3"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/store/sqlstore"
	"go.mau.fi/whatsmeow/types"
	waLog "go.mau.fi/whatsmeow/util/log"
)

// No callbacks into the window or C pointers are retained by a goroutine.
// The client and store are initialized and closed by run. An immutable
// identity snapshot is published to the main thread after authentication.
type session struct {
	aliases   identities
	timers    chatTimers
	transfers chan transfer
	portraits portraitStore
	context.Context
	cancel       context.CancelFunc
	finished     chan struct{}
	client       *whatsmeow.Client
	requests     chan request
	reads        chan request
	events       chan record
	tailMu       sync.Mutex
	tail         []record
	state        sync.Mutex
	pairing      atomic.Uint32
	unlinking    atomic.Bool
	disconnected bool
	id, lid      types.JID
	name         string
	online       atomic.Pointer[whatsmeow.Client]
}
type record map[string]any
type request struct {
	op, chat, body, id string
	ref                reference
	before             int64
	target             string // destination at enqueue; chat remains the archive key
	connection         *whatsmeow.Client
}

var active atomic.Pointer[session]

func newSession() *session {
	ctx, cancel := context.WithCancel(context.Background())
	return &session{transfers: make(chan transfer, 4), Context: ctx, cancel: cancel, finished: make(chan struct{}), requests: make(chan request, 32), reads: make(chan request, 160), events: make(chan record, 192)}
}

func (s *session) emit(r record) {
	select {
	case s.events <- r:
	case <-s.Done():
		// A worker can finish with an acknowledgement or unlink while the
		// consumer is waiting for shutdown. Preserve it behind the full queue.
		s.tailMu.Lock()
		s.tail = append(s.tail, r)
		s.tailMu.Unlock()
	}
}

func (s *session) nextEvent() record {
	select {
	case r := <-s.events:
		return r
	default:
	}
	s.tailMu.Lock()
	defer s.tailMu.Unlock()
	if len(s.tail) == 0 {
		return nil
	}
	r := s.tail[0]
	s.tail[0] = nil
	s.tail = s.tail[1:]
	return r
}

// Only a dedicated private directory and one device are supported. Never
// guess which account to use when a misconfigured store contains several.
func openDevice(ctx context.Context, path string) (*sqlstore.Container, *store.Device, error) {
	parent, err := os.Lstat(filepath.Dir(path))
	if err != nil || !parent.IsDir() || parent.Mode().Perm()&0077 != 0 {
		return nil, nil, os.ErrPermission
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR|os.O_EXCL, 0600)
	if err == nil {
		if err = file.Close(); err != nil {
			return nil, nil, err
		}
	} else if !os.IsExist(err) {
		return nil, nil, err
	}
	info, err := os.Lstat(path)
	if err != nil || !info.Mode().IsRegular() || info.Mode().Perm()&0077 != 0 {
		return nil, nil, os.ErrPermission
	}
	uri := (&url.URL{Scheme: "file", Path: path}).String() + "?mode=rw&_foreign_keys=on&_busy_timeout=1500"
	db, err := sqlstore.New(ctx, "sqlite3", uri, waLog.Noop)
	if err != nil {
		return nil, nil, err
	}
	devices, err := db.GetAllDevices(ctx)
	if err != nil || len(devices) > 1 {
		_ = db.Close()
		if err == nil {
			err = os.ErrInvalid
		}
		return nil, nil, err
	}
	if len(devices) == 0 {
		return db, db.NewDevice(), nil
	}
	return db, devices[0], nil
}

func (s *session) run(path string) {
	defer close(s.finished)
	defer s.cancel()
	db, dev, err := openDevice(s, path)
	if err != nil {
		s.post(record{"kind": "storage"})
		return
	}
	defer db.Close()
	if s.Err() != nil {
		return
	}
	s.id, s.lid, s.name = dev.GetJID(), dev.GetLID(), dev.PushName
	if runtime.GOOS == "ios" && s.id.Server == types.DefaultUserServer && s.id.User != "" {
		// A database left after unpairing can have no linked device. Only
		// expose the matching offline archive after checking the device row.
		s.emit(record{"kind": "account", "chat": s.id.ToNonAD().String(), "name": s.name})
	}
	s.aliases.store = db.LIDMap
	s.client = whatsmeow.NewClient(dev, waLog.Noop)
	s.timers.groupInfo = s.client.GetGroupInfo
	s.client.BackgroundEventCtx = s
	s.client.AddEventHandler(s.handle)
	var workers sync.WaitGroup
	defer func() {
		s.cancel()
		s.online.Store(nil)
		s.client.Disconnect()
		s.client.RemoveEventHandlers()
		workers.Wait()
	}()
	if dev.ID == nil {
		codes, err := s.client.GetQRChannel(s)
		if err != nil {
			s.post(record{"kind": "error"})
			return
		}
		workers.Go(func() { s.listenQR(codes) })
	}
	if err := s.client.ConnectContext(s); err != nil {
		s.post(record{"kind": "error"})
		return
	}
	// Opt-in reads for a newly opened page can number up to 80. They
	// must never compete with sends for queue space or block the sender.
	workers.Go(func() {
		for {
			select {
			case <-s.Done():
				return
			case q := <-s.reads:
				if s.Err() != nil {
					return
				}
				s.execute(q)
			}
		}
	})
	workers.Go(s.transferLoop)
	workers.Go(s.portraitLoop)
	for {
		select {
		case <-s.Done():
			return
		case q := <-s.requests:
			if s.Err() != nil {
				return
			}
			if q.op == "phone" {
				s.pairByPhone(q.body, s.client.PairPhone)
			} else {
				s.execute(q)
			}
		}
	}
}

// Target validation is stricter than ParseJID, which also accepts server-only,
// device-addressed and nonnumeric JIDs and ignores extra @ components.
func chatID(raw string) (types.JID, bool) {
	if len(raw) > 80 {
		return types.EmptyJID, false
	}
	id, err := types.ParseJID(raw)
	if err != nil || id.User == "" || id != id.ToNonAD() || id.String() != raw {
		return types.EmptyJID, false
	}
	switch id.Server {
	case types.DefaultUserServer, types.HiddenUserServer, types.GroupServer:
	default:
		return types.EmptyJID, false
	}
	dash := false
	for i, ch := range id.User {
		if ch >= '0' && ch <= '9' {
			continue
		}
		if ch == '-' && id.Server == types.GroupServer && !dash && i > 0 && i < len(id.User)-1 {
			dash = true
			continue
		}
		return types.EmptyJID, false
	}
	return id, true
}

func (s *session) enqueue(q request) (string, bool) {
	q.connection = s.online.Load()
	to, valid := chatID(q.chat)
	if q.connection == nil || s.Err() != nil || !valid || s.unlinking.Load() {
		return "", false
	}
	// These synchronous archive calls never queue work or wait on the
	// event publisher. A pending timer event can precede its SQLite row.
	if q.op == "timer" {
		return "", s.restoreTimer(q)
	}
	if q.op == "untimed" {
		t, _ := s.timer(q.chat)
		return "", to.Server != types.GroupServer && q.body == q.account() && validID(q.id) && t.seconds == 0
	}
	// Capture the verified destination once. Queued sends cannot follow
	// subsequent changes to a contact or the active conversation.
	q.target = s.canonical(q.chat)
	switch q.op {
	case "send":
		if !validText(q.body) {
			return "", false
		}
		q.id = q.connection.GenerateMessageID()
	case "reply", "edit", "delete", "reaction":
		if !s.bindMessage(&q, to) {
			return "", false
		}
	case "unlink":
		if q.chat != q.account() || q.body != q.account() || q.id != "unlink" || !s.unlinking.CompareAndSwap(false, true) {
			return "", false
		}
	case "older":
		if !q.bindHistory() {
			return "", false
		}
	case "pin", "archive", "mute", "group_name", "info":
		if !q.validChatAction(to) {
			return "", false
		}
	case "read", "played":
		if !validID(q.id) {
			return "", false
		}
		if to.Server == types.GroupServer {
			if from, ok := chatID(q.body); !ok || from.Server == types.GroupServer {
				return "", false
			}
			q.ref.sender = q.body
			q.ref.canonical = s.canonical(q.body)
			q.body = q.ref.canonical
		} else {
			q.body = ""
		}
	case "typing", "paused":
	default:
		return "", false
	}
	queue := s.requests
	if q.op == "read" {
		queue = s.reads
	}
	select {
	case queue <- q:
		return q.id, true
	default:
		if q.op == "unlink" {
			s.unlinking.Store(false)
		}
		return "", false
	}
}

// Never redirect a previously queued operation. If evidence for an
// inferred phone target has since conflicted, fail that operation instead.
func (s *session) targetCurrent(q request) bool {
	return (q.chat == q.target || s.canonical(q.chat) == q.target) &&
		(q.ref.sender == q.ref.canonical || s.canonical(q.ref.sender) == q.ref.canonical)
}

func (s *session) execute(q request) {
	// Never replay a queued operation after a disconnect or a new pairing.
	to, ok := chatID(q.target)
	if !ok || q.connection == nil {
		return
	}
	connected := s.online.Load() == q.connection && s.client.IsLoggedIn() && s.Err() == nil && s.targetCurrent(q)
	ctx, cancel := context.WithTimeout(s, 45*time.Second)
	defer cancel()
	if !connected {
		if q.op == "unlink" {
			s.unlinking.Store(false)
		}
		switch q.op {
		case "read", "played", "typing", "paused":
		default:
			s.post(q.failure())
		}
		return
	}
	switch q.op {
	case "unlink":
		s.unlink(ctx, q, s.client.Logout)
	case "older":
		s.fetchOlder(ctx, q, to, s.client.SendPeerMessage)
	case "send", "reply", "edit", "delete", "reaction":
		s.sendAction(ctx, q, to, s.client.SendMessage)
	case "pin", "archive", "mute", "group_name", "info":
		s.chatAction(ctx, q, to, s.client)
	case "read", "played":
		if (q.op == "played" || to.Server != types.GroupServer) && s.client.GetPrivacySettings(ctx).ReadReceipts != types.PrivacySettingAll {
			return
		}
		s.confirmRead(ctx, q, to, s.client.MarkRead)
	case "typing", "paused":
		state := types.ChatPresenceComposing
		if q.op == "paused" {
			state = types.ChatPresencePaused
		}
		_ = s.client.SendChatPresence(ctx, to, state, types.ChatPresenceMediaText)
	}
}

//export DeskLink
func DeskLink(path *C.char) C.int {
	p := C.GoString(path)
	if !filepath.IsAbs(p) || filepath.Clean(p) != p {
		return 0
	}
	s := newSession()
	if !active.CompareAndSwap(nil, s) {
		s.cancel()
		return 0
	}
	go s.run(p)
	return 1
}

//export DeskPairPhone
func DeskPairPhone(phone *C.char) C.int {
	s := active.Load()
	if s == nil || phone == nil || !s.queuePairing(C.GoString(phone)) {
		return 0
	}
	return 1
}

//export DeskEvent
func DeskEvent() *C.char {
	if s := active.Load(); s != nil {
		if e := s.nextEvent(); e != nil {
			raw, err := json.Marshal(e)
			if err == nil {
				return C.CString(string(raw))
			}
		}
	}
	return nil
}

//export DeskRequest
func DeskRequest(operation, jid, value, token *C.char) *C.char {
	s := active.Load()
	if s == nil {
		return nil
	}
	id, ok := s.enqueue(request{op: C.GoString(operation), chat: C.GoString(jid), body: C.GoString(value), id: C.GoString(token)})
	if !ok {
		return nil
	}
	return C.CString(id)
}

//export DeskMedia
func DeskMedia(op, jid, item, path *C.char) *C.char {
	s := active.Load()
	if s == nil {
		return nil
	}
	id, ok := s.queueMedia(C.GoString(op), C.GoString(jid), C.GoString(item), C.GoString(path))
	if !ok {
		return nil
	}
	return C.CString(id)
}

//export DeskSendMedia
func DeskSendMedia(jid, mime, path, caption, replyID, replyJSON *C.char) *C.char {
	s := active.Load()
	if s == nil {
		return nil
	}
	id, ok := s.queueAttachment("send", C.GoString(jid), C.GoString(mime), C.GoString(path), C.GoString(caption), C.GoString(replyID), C.GoString(replyJSON))
	if !ok {
		return nil
	}
	return C.CString(id)
}

// DeskQuiesce leaves buffered events readable until the host calls DeskStop.
//
//export DeskQuiesce
func DeskQuiesce() {
	if s := active.Load(); s != nil {
		s.cancel()
		<-s.finished
	}
}

//export DeskStop
func DeskStop() {
	if s := active.Load(); s != nil {
		s.cancel()
		// The native host releases its one-instance lock when we return.
		<-s.finished
		active.CompareAndSwap(s, nil)
	}
}
func main() {}
