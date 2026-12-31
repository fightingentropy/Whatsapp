package main

import (
	"strings"
	"testing"
)

func TestPairingImage(t *testing.T) {
	buf := make([]byte, pairingBytes+1)
	if pairingImage("", buf) || pairingImage(strings.Repeat("a", 2049), buf) || pairingImage("abc", buf[:pairingBytes-1]) {
		t.Fatal("accepted invalid QR input")
	}
	if !pairingImage(strings.Repeat("1234,", 48), buf) || buf[pairingBytes] != 0 {
		t.Fatal("size mismatch")
	}
	black := 0
	for i := 0; i < pairingBytes; i += 4 {
		if buf[i+3] != 255 || buf[i] != buf[i+1] || buf[i] != buf[i+2] {
			t.Fatal("invalid RGBA")
		}
		if buf[i] == 0 {
			black++
		}
	}
	if black == 0 || buf[0] != 255 || buf[pairingBytes-4] != 255 {
		t.Fatal("no code or missing border")
	}
}
