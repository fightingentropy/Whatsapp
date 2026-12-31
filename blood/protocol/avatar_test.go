package main

import (
	"bytes"
	"context"
	"fmt"
	"image"
	"image/color"
	"image/jpeg"
	"image/png"
	"io"
	"net/http"
	"testing"
	"time"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
)

type portraitTransport func(*http.Request) (*http.Response, error)

func (f portraitTransport) RoundTrip(req *http.Request) (*http.Response, error) { return f(req) }

func TestPortraitDownload(t *testing.T) {
	const good = "https://pps.whatsapp.net/preview"
	pic := image.NewRGBA(image.Rect(0, 0, 96, 48))
	for y := range 48 {
		for x := range 96 {
			c := color.RGBA{255, 0, 0, 255}
			if x >= 24 && x < 72 {
				c = color.RGBA{0, 210, 35, 255}
			}
			pic.SetRGBA(x, y, c)
		}
	}
	var body bytes.Buffer
	if err := png.Encode(&body, pic); err != nil {
		t.Fatal(err)
	}
	count := 0
	code := http.StatusOK
	network := portraitTransport(func(req *http.Request) (*http.Response, error) {
		count++
		if req.URL.String() != good || req.Method != "GET" || req.Header.Get("Cookie") != "" || req.Header.Get("Authorization") != "" {
			t.Fatal("unexpected request")
		}
		return &http.Response{StatusCode: code, Header: http.Header{"Location": {"https://example.org/"}}, Body: io.NopCloser(bytes.NewReader(body.Bytes()))}, nil
	})
	for _, url := range []string{"", "http://pps.whatsapp.net/a", "https://pps.whatsapp.net.evil.org/", "https://attacker@pps.whatsapp.net/a", "file:///foo", "https://localhost/", "https://pps.whatsapp.net:8080/"} {
		if _, err := downloadPortrait(t.Context(), url, network); err == nil || count != 0 {
			t.Fatal("unsafe URL accepted")
		}
	}
	dst, err := downloadPortrait(t.Context(), good, network)
	if err != nil || count != 1 || len(dst) != portraitBytes {
		t.Fatal("preview rejected")
	}
	if dst[3] != 0 || dst[len(dst)-1] != 0 {
		t.Fatal("corners should be transparent")
	}
	for _, i := range []int{4 * (43*86 + 1), 4 * (43*86 + 43), 4 * (43*86 + 84)} {
		if !bytes.Equal(dst[i:i+4], []byte{0, 210, 35, 255}) {
			t.Fatal("expected square center crop")
		}
	}
	code = http.StatusFound
	if _, err := downloadPortrait(t.Context(), good, network); err == nil || count != 2 {
		t.Fatal("redirect accepted")
	}
	code = http.StatusOK
	body.Write(make([]byte, portraitMaxBody))
	if _, err := downloadPortrait(t.Context(), good, network); err == nil {
		t.Fatal("oversized body accepted")
	}
	body.Reset()
	if err := png.Encode(&body, image.NewRGBA(image.Rect(0, 0, 1025, 10))); err != nil {
		t.Fatal(err)
	}
	if _, err := downloadPortrait(t.Context(), good, network); err == nil {
		t.Fatal("oversized dimensions accepted")
	}
	body.Reset()
	if err := jpeg.Encode(&body, pic, nil); err != nil {
		t.Fatal(err)
	}
	if dst, err := downloadPortrait(t.Context(), good, network); err != nil || len(dst) != portraitBytes {
		t.Fatal("jpeg preview rejected")
	}
	if _, err := portraitPixels([]byte("broken")); err == nil {
		t.Fatal("malformed image accepted")
	}
}

func TestPortraitCache(t *testing.T) {
	s := newSession()
	defer s.cancel()
	c := &whatsmeow.Client{}
	p := &s.portraits
	p.open()
	defer p.close()
	now := time.Now()
	id := types.NewJID("111", types.DefaultUserServer)
	dst := make([]byte, portraitBytes)
	for range 5 {
		if p.poll(id, c, 0, dst, now) != 0 {
			t.Fatal("missing image was ready")
		}
	}
	if len(p.queue) != 1 {
		t.Fatal("duplicate lookup")
	}
	data := bytes.Repeat([]byte{111}, portraitBytes)
	p.finish(<-p.queue, data, nil, now)
	version := p.poll(id, c, 0, dst, now)
	if version == 0 || !bytes.Equal(data, dst) {
		t.Fatal("fresh image missing")
	}
	clear(dst)
	if p.poll(id, c, version, dst, now) != version || dst[0] != 0 || len(p.queue) > 0 {
		t.Fatal("unchanged texture copied or queued again")
	}
	now = now.Add(16 * time.Minute)
	p.poll(id, c, version, dst, now)
	p.finish(<-p.queue, nil, context.DeadlineExceeded, now)
	if p.poll(id, c, 0, dst, now) != version || !bytes.Equal(dst, data) || len(p.queue) > 0 {
		t.Fatal("refresh failure lost a previous photo or retried immediately")
	}
	now = now.Add(3 * time.Minute)
	p.poll(id, c, version, dst, now)
	p.finish(<-p.queue, nil, whatsmeow.ErrProfilePictureUnauthorized, now)
	if p.poll(id, c, version, dst, now) != 0 || len(p.queue) > 0 {
		t.Fatal("hidden image still available")
	}
	s.handle(&events.Picture{JID: id})
	p.poll(id, c, 0, dst, now)
	job := <-p.queue
	s.handle(&events.Picture{JID: id, Remove: true})
	p.finish(job, data, nil, now)
	if p.poll(id, c, 0, dst, time.Now()) != 0 || len(p.queue) > 0 {
		t.Fatal("late response restored removed picture")
	}
}

func TestPortraitLimitsAndSessionIsolation(t *testing.T) {
	var p portraitStore
	p.open()
	now := time.Now()
	c := &whatsmeow.Client{}
	dst := make([]byte, portraitBytes)
	for i := range 200 {
		id := types.NewJID(fmt.Sprint(i), types.DefaultUserServer)
		p.poll(id, c, 0, dst, now)
	}
	if len(p.queue) != cap(p.queue) || len(p.cache) != cap(p.queue) {
		t.Fatal("queue isn't bounded")
	}
	for len(p.queue) > 0 {
		p.finish(<-p.queue, dst, nil, now)
	}
	for i := range 200 {
		id := types.NewJID(fmt.Sprint(i+300), types.DefaultUserServer)
		p.poll(id, c, 0, dst, now.Add(time.Duration(i+1)*time.Second))
		p.finish(<-p.queue, dst, nil, now)
	}
	if len(p.cache) != portraitLimit {
		t.Fatal("unbounded image cache")
	}
	p.close()
	if p.cache != nil || p.queue != nil {
		t.Fatal("session retained private images")
	}
	p.open()
	defer p.close()
	if p.poll(types.NewJID("499", types.DefaultUserServer), nil, 0, dst, now) != 0 || len(p.queue) > 0 {
		t.Fatal("offline session shared data or requested lookup")
	}
}
