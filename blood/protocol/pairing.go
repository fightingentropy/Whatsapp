package main

import (
	"context"
	"strings"
	"time"

	"go.mau.fi/whatsmeow"
)

// The QR channel is the authority for both link methods. Pairing requests
// belong to one session only and cannot cross an expiration or reconnect.
const (
	noQR uint32 = iota
	qrReady
	phonePending
	phoneIssued
)

func internationalNumber(input string) (string, bool) {
	if len(input) > 48 {
		return "", false
	}
	input = strings.TrimSpace(input)
	input = strings.TrimPrefix(input, "+")
	var digits strings.Builder
	for _, c := range input {
		switch {
		case c >= '0' && c <= '9':
			digits.WriteRune(c)
		case c == ' ' || c == '(' || c == ')' || c == '-':
		default:
			return "", false
		}
	}
	n := digits.String()
	return n, len(n) >= 7 && len(n) <= 15 && n[0] != '0'
}

func (s *session) queuePairing(raw string) bool {
	phone, ok := internationalNumber(raw)
	if !ok || s.Err() != nil || s.online.Load() != nil || !s.pairing.CompareAndSwap(qrReady, phonePending) {
		return false
	}
	select {
	case s.requests <- request{op: "phone", body: phone}:
		return true
	default:
		s.pairing.CompareAndSwap(phonePending, qrReady)
		return false
	}
}

type pairPhone func(context.Context, string, bool, whatsmeow.PairClientType, string) (string, error)

func (s *session) pairByPhone(number string, pair pairPhone) {
	if s.pairing.Load() != phonePending || s.Err() != nil || s.online.Load() != nil {
		return
	}
	ctx, cancel := context.WithTimeout(s, 20*time.Second)
	defer cancel()
	// The service accepts a browser/OS label even for native companions.
	code, err := pair(ctx, number, true, whatsmeow.PairClientMacOS, "Safari (Mac OS)")
	s.state.Lock()
	defer s.state.Unlock()
	if s.Err() != nil || !s.id.IsEmpty() || s.pairing.Load() != phonePending {
		return
	}
	if err != nil || code == "" {
		s.pairing.Store(qrReady)
		s.post(record{"kind": "phone_failed"})
	} else {
		s.pairing.Store(phoneIssued)
		s.post(record{"kind": "phone", "code": code})
	}
}
