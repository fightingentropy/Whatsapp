package main

// #include <stddef.h>
import "C"

import (
	"bytes"
	"context"
	"errors"
	"image"
	_ "image/jpeg"
	_ "image/png"
	"io"
	"math"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
	"unsafe"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/types"
)

const (
	portraitSide    = 86 // 43 pt at 2x
	portraitBytes   = 4 * portraitSide * portraitSide
	portraitLimit   = 96
	portraitMaxBody = 1 << 20
)

// No URLs, contact data or pictures are written to disk. Each linked
// session has its own bounded cache and one cancellable download worker.
type portraitStore struct {
	sync.Mutex
	cache  map[types.JID]*portraitEntry
	queue  chan portraitJob
	serial uint64
}
type portraitEntry struct {
	touched, retry time.Time
	pending        bool
	version        uint64
	pixels         []byte
}
type portraitJob struct {
	id         types.JID
	entry      *portraitEntry
	connection *whatsmeow.Client
}

func (p *portraitStore) open() {
	p.Lock()
	defer p.Unlock()
	p.cache = make(map[types.JID]*portraitEntry)
	p.queue = make(chan portraitJob, 8)
}
func (p *portraitStore) close() {
	p.Lock()
	defer p.Unlock()
	p.cache = nil
	p.queue = nil
}

// Lookups never wait for network or image decoding. Reuse an existing
// texture when its revision is unchanged. Never retain caller-owned bytes.
func (p *portraitStore) poll(id types.JID, c *whatsmeow.Client, previous uint64, dst []byte, now time.Time) uint64 {
	p.Lock()
	defer p.Unlock()
	if p.cache == nil || len(dst) < portraitBytes {
		return 0
	}
	e := p.cache[id]
	if e == nil {
		if c == nil || len(p.queue) == cap(p.queue) {
			return 0
		}
		if len(p.cache) >= portraitLimit {
			var oldest types.JID
			for key, other := range p.cache {
				if !other.pending && (oldest.IsEmpty() || other.touched.Before(p.cache[oldest].touched)) {
					oldest = key
				}
			}
			if oldest.IsEmpty() {
				return 0
			}
			delete(p.cache, oldest)
		}
		e = &portraitEntry{}
		p.cache[id] = e
	}
	e.touched = now
	if c != nil && !e.pending && !now.Before(e.retry) {
		select {
		case p.queue <- portraitJob{id, e, c}:
			e.pending = true
		default:
		}
	}
	if e.version != previous {
		copy(dst, e.pixels)
	}
	return e.version
}

//export desk_portrait
func desk_portrait(chat *C.uchar, n C.size_t, version C.ulonglong, out *C.uchar, capacity C.size_t) C.ulonglong {
	s := active.Load()
	if s == nil || s.Err() != nil || s.unlinking.Load() || chat == nil || n == 0 || n > 80 || out == nil || capacity < portraitBytes {
		return 0
	}
	id, ok := chatID(C.GoStringN((*C.char)(unsafe.Pointer(chat)), C.int(n)))
	if !ok {
		return 0
	}
	dst := unsafe.Slice((*byte)(unsafe.Pointer(out)), portraitBytes)
	return C.ulonglong(s.portraits.poll(id, s.online.Load(), uint64(version), dst, time.Now()))
}

// Replace the entry, so a late completion for the old picture cannot
// repopulate a removed or changed photo.
func (p *portraitStore) invalidate(id types.JID, removed bool) {
	p.Lock()
	defer p.Unlock()
	if old := p.cache[id]; old != nil {
		delete(p.cache, id)
		if removed {
			p.cache[id] = &portraitEntry{touched: old.touched, retry: time.Now().Add(15 * time.Minute)}
		}
	}
}

func (p *portraitStore) finish(job portraitJob, pixels []byte, err error, now time.Time) {
	p.Lock()
	defer p.Unlock()
	e := p.cache[job.id]
	if e != job.entry {
		return
	}
	e.pending = false
	e.retry = now.Add(15 * time.Minute)
	switch {
	case errors.Is(err, whatsmeow.ErrProfilePictureUnauthorized), errors.Is(err, whatsmeow.ErrProfilePictureNotSet):
		e.pixels, e.version = nil, 0
	case err != nil || len(pixels) != portraitBytes:
		e.retry = now.Add(2 * time.Minute) // preserve the last image on a transient failure
	default:
		p.serial++
		e.pixels, e.version = pixels, p.serial
	}
}

func (s *session) portraitLoop() {
	p := &s.portraits
	p.open()
	defer p.close()
	for {
		select {
		case <-s.Done():
			return
		case job := <-p.queue:
			current := func() bool { return s.Err() == nil && !s.unlinking.Load() && s.online.Load() == job.connection }
			p.Lock()
			visible := p.cache[job.id] == job.entry && time.Since(job.entry.touched) < 2*time.Second
			if !visible || !current() {
				job.entry.pending = false
				p.Unlock()
				continue
			}
			p.Unlock()
			ctx, cancel := context.WithTimeout(s, 8*time.Second)
			info, err := s.client.GetProfilePictureInfo(ctx, job.id, &whatsmeow.GetProfilePictureParams{Preview: true})
			var pixels []byte
			if err == nil && info != nil && current() {
				pixels, err = downloadPortrait(ctx, info.URL, nil)
			}
			cancel()
			if current() {
				p.finish(job, pixels, err, time.Now())
			} else {
				p.Lock()
				job.entry.pending = false
				p.Unlock()
			}
			select {
			case <-s.Done():
				return
			case <-time.After(300 * time.Millisecond):
			}
		}
	}
}

var errPortrait = errors.New("unavailable profile picture")

// Only the authenticated picture lookup above supplies a URL. Never
// follow redirects, use browser cookies, or accept unbounded image data.
func downloadPortrait(ctx context.Context, raw string, transport http.RoundTripper) ([]byte, error) {
	if len(raw) > 8192 {
		return nil, errPortrait
	}
	u, err := url.Parse(raw)
	if err != nil || u.Scheme != "https" || u.User != nil || u.Port() != "" || u.Fragment != "" {
		return nil, errPortrait
	}
	host := strings.ToLower(u.Hostname())
	if !strings.HasSuffix(host, ".whatsapp.net") && !strings.HasSuffix(host, ".whatsapp.com") && !strings.HasSuffix(host, ".fbcdn.net") {
		return nil, errPortrait
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, raw, nil)
	if err != nil {
		return nil, errPortrait
	}
	client := http.Client{Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	res, err := client.Do(req)
	if err != nil {
		return nil, errPortrait
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK || res.ContentLength > portraitMaxBody {
		return nil, errPortrait
	}
	data, err := io.ReadAll(io.LimitReader(res.Body, portraitMaxBody+1))
	if err != nil || len(data) > portraitMaxBody {
		return nil, errPortrait
	}
	return portraitPixels(data)
}

func portraitPixels(data []byte) ([]byte, error) {
	cfg, format, err := image.DecodeConfig(bytes.NewReader(data))
	if err != nil || (format != "jpeg" && format != "png") || cfg.Width < 1 || cfg.Height < 1 || cfg.Width > 1024 || cfg.Height > 1024 {
		return nil, errPortrait
	}
	src, _, err := image.Decode(bytes.NewReader(data))
	if err != nil {
		return nil, errPortrait
	}
	b := src.Bounds()
	size := min(b.Dx(), b.Dy())
	left, top := b.Min.X+(b.Dx()-size)/2, b.Min.Y+(b.Dy()-size)/2
	dst := make([]byte, portraitBytes)
	const radius = portraitSide / 2.0
	for y := range portraitSide {
		for x := range portraitSide {
			coverage := min(1.0, radius+0.5-math.Hypot(float64(x)+0.5-radius, float64(y)+0.5-radius))
			if coverage <= 0 {
				continue
			}
			r, g, b, a := src.At(left+(2*x+1)*size/(2*portraitSide), top+(2*y+1)*size/(2*portraitSide)).RGBA()
			i := 4 * (y*portraitSide + x)
			for c, v := range [...]uint32{r, g, b, a} {
				dst[i+c] = byte(float64(v)*coverage/257 + 0.5)
			}
		}
	}
	return dst, nil
}
