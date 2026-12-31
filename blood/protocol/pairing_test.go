package main

import (
	"context"
	"errors"
	"sync"
	"testing"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

func TestPhonePairingScope(t *testing.T) {
	s := newSession()
	defer s.cancel()
	codes := make(chan whatsmeow.QRChannelItem)
	var wg sync.WaitGroup
	wg.Go(func() { s.listenQR(codes) })
	phone := "+1 (555) 010-0202"
	qr := whatsmeow.QRChannelItem{Event: whatsmeow.QRChannelEventCode, Code: "local fixture"}
	if s.queuePairing(phone) {
		t.Fatal("accepted before QR channel opened")
	}
	codes <- qr
	next(t, s, "qr")
	for _, bad := range []string{"", "+000000000", "++15550100202", "+1555", "1234567890123456", "123 4567 ext 77", "123\n45678"} {
		if s.queuePairing(bad) {
			t.Fatal("accepted invalid phone number")
		}
	}
	fail := true
	issue := func(_ context.Context, number string, notify bool, client whatsmeow.PairClientType, _ string) (string, error) {
		if number != "15550100202" || !notify || client != whatsmeow.PairClientMacOS {
			t.Fatal("pair request changed")
		}
		if fail {
			return "", errors.New("fixture rejection")
		}
		return "TEST-CODE", nil
	}
	for range 2 {
		if !s.queuePairing(phone) || s.queuePairing(phone) {
			t.Fatal("parallel pairing attempted")
		}
		q := <-s.requests
		s.pairByPhone(q.body, issue)
		if fail {
			if len(next(t, s, "phone_failed")) != 1 {
				t.Fatal("pairing data leaked on failure")
			}
			fail = false
		} else {
			if r := next(t, s, "phone"); r["code"] != "TEST-CODE" || len(r) != 2 {
				t.Fatal("wrong pairing response")
			}
			if s.queuePairing(phone) {
				t.Fatal("replaced outstanding code")
			}
		}
	}
	codes <- qr
	next(t, s, "qr")
	if s.queuePairing(phone) {
		t.Fatal("QR rotation invalidated a phone code")
	}
	codes <- whatsmeow.QRChannelTimeout
	wg.Wait()
	next(t, s, "expired")
	if s.queuePairing(phone) {
		t.Fatal("new request after QR expiry")
	}
}

func TestPhoneLinkDoesNotSurviveLoginOrExpiry(t *testing.T) {
	for _, success := range []bool{true, false} {
		s := newSession()
		s.pairing.Store(qrReady)
		if !s.queuePairing("+15550100202") {
			t.Fatal("not queued")
		}
		q := <-s.requests
		s.pairByPhone(q.body, func(context.Context, string, bool, whatsmeow.PairClientType, string) (string, error) {
			if success {
				s.handle(&events.PairSuccess{ID: types.NewJID("100", types.DefaultUserServer)})
			} else {
				s.pairing.Store(noQR)
			}
			return "TEST-CODE", nil
		})
		if len(s.events) > 0 || s.queuePairing("+15550100202") {
			t.Fatal("late phone response survived session change")
		}
		s.cancel()
	}
}
