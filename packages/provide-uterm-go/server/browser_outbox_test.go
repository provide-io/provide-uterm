//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// Over real sockets: whoever prints does not wait for a browser that does not read,
// another browser gets it all, and that one the last screen when it reads again.
func TestABrowserThatReadsSlowlyHoldsUpNobodyElse(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("s1", "admin1", "public")
	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	url := "ws" + strings.TrimPrefix(httpSrv.URL, "http") + "/ws/browser/s1/term"
	ts.hub.Registry.Put("s1", &hub.WorkerTermState{
		Browsers: map[hub.BrowserConn]string{}, LastSnapshot: map[string]any{"type": "snapshot", "screen": "the last screen"},
	})

	fast := dialBrowser(t, ctx, url, "fast", "admin")
	fast.joined(t, ctx)
	slow, _, err := websocket.Dial(ctx, url, &websocket.DialOptions{HTTPHeader: http.Header{"X-Subject": {"slow"}, "X-Role": {"admin"}}})
	if err != nil {
		t.Fatal(err)
	}
	defer slow.CloseNow() //nolint:errcheck // test cleanup
	slow.SetReadLimit(-1)
	readUntil := func(what string) int {
		for read := 1; ; read++ {
			_, raw, err := slow.Read(ctx)
			if err != nil {
				t.Fatalf("%s: after %d frames: %v", what, read, err)
			}
			if strings.Contains(string(raw), what) {
				return read
			}
		}
	}
	(&browserClient{conn: slow}).send(t, ctx, map[string]any{"type": "ping"})
	readUntil(`"pong"`)

	const frames, size = 400, 64 << 10 // far more than sockets hold by themselves
	printing := time.Duration(0)
	for frame := range frames {
		began := time.Now()
		if err := ts.hub.Broadcast(ctx, "s1", map[string]any{"type": "term", "data": strings.Repeat(".", size)}); err != nil {
			t.Fatal(err)
		}
		printing += time.Since(began)
		// The other one has read this before the next comes: one that falls behind, as
		// it may on a busy machine, would rightly get a screen instead.
		for got := 0; got < size; {
			select {
			case text := <-fast.data:
				got += len(text)
			case <-fast.frames:
			case <-ctx.Done():
				t.Fatalf("the other browser got %d of %d characters of frame %d", got, size, frame)
			}
		}
	}
	if printing > outboxHoldUp*5 {
		t.Errorf("printing took %s", printing)
	}
	if read := readUntil("the last screen"); read >= frames {
		t.Errorf("%d frames came before the last screen", read)
	}
}

// A browser that is behind is sent what waits before it is closed, but is not waited
// for any longer than that.
func TestWhatWaitsHasAMomentBeforeAClose(t *testing.T) {
	for _, reads := range []bool{true, false} {
		synctest.Test(t, func(t *testing.T) {
			browser := &readingBrowser{mayRead: make(chan struct{}, 9), readsOn: make(chan struct{})}
			outbox := newBrowserOutbox(browser.peer(), newSessionPace(), outboxIdleLimit)
			defer outbox.stop()
			for _, frame := range []string{"1|", "2|", "3|"} {
				if err := outbox.send(frame); err != nil {
					t.Fatal(err)
				}
			}
			if reads {
				time.AfterFunc(outboxLastWords/2, func() { browser.reads(nil) })
			}
			began := time.Now()
			outbox.lastWords()
			took := time.Since(began)
			if want := map[bool]time.Duration{true: outboxLastWords / 2, false: outboxLastWords}[reads]; took != want {
				t.Errorf("reads %v: waited %s, want %s", reads, took, want)
			}
			if got, _, _ := browser.told(); reads && len(got) != 3 || !reads && len(got) != 0 {
				t.Errorf("reads %v: got %v", reads, got)
			}
			if err := outbox.send("4|"); !errors.Is(err, hub.ErrTooSlow) {
				t.Errorf("after the last words: %v", err)
			}
		})
	}
}

// A browser that has gone is said to be, and one whose screen may not be shown is
// closed.
func TestABrowserThatCannotBeSentAnythingIsLeft(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		browser := &readingBrowser{}
		peer := browser.peer()
		peer.write = func(context.Context, string) error { return errors.New("broken pipe") }
		gone := newBrowserOutbox(peer, newSessionPace(), outboxIdleLimit)
		if err := gone.send("1|"); !errors.Is(err, errBrowserGone) {
			t.Errorf("the first: %v", err)
		}
		if err := gone.send("2|"); err == nil {
			t.Error("the second is taken")
		}
		gone.stop()
		if _, closed, _ := browser.told(); closed != nil {
			t.Errorf("closed %v, which had gone", closed)
		}
	})
	for _, fails := range []string{"screen", "write"} {
		synctest.Test(t, func(t *testing.T) {
			browser := &readingBrowser{mayRead: make(chan struct{}, 9), readsOn: make(chan struct{})}
			peer := browser.peer()
			if fails == "screen" {
				peer.lastScreen = func(context.Context) (string, error) { return "", errors.New("the policy fails") }
			} else {
				write := peer.write
				peer.write = func(ctx context.Context, text string) error {
					if strings.Contains(text, "last|") {
						return errors.New("broken pipe")
					}
					return write(ctx, text)
				}
			}
			outbox := newBrowserOutbox(peer, newSessionPace(), outboxIdleLimit)
			defer outbox.stop()
			for range 2 {
				if err := outbox.send(strings.Repeat(".", hub.MaxWaitingChars+1)); err != nil {
					t.Fatal(err)
				}
			}
			browser.reads(nil)
			synctest.Wait()
			if _, closed, _ := browser.told(); (closed != nil) != (fails == "screen") {
				t.Errorf("%s fails: closed %v", fails, closed)
			}
			if outbox.send("3|") == nil {
				t.Errorf("%s fails: it is sent more", fails)
			}
		})
	}
}

// A session is forgotten with its last browser.
func TestAPaceIsKeptWhileSomebodyWatches(t *testing.T) {
	var paces sessionPaces
	one, leaveOne := paces.join("s1")
	two, leaveTwo := paces.join("s1")
	other, leaveOther := paces.join("s2")
	defer leaveOther()
	if one != two || one == other {
		t.Error("a pace is not that of the session")
	}
	leaveOne()
	if again, leave := paces.join("s1"); again != one {
		t.Error("it is another one while somebody watches")
	} else {
		leave()
	}
	leaveTwo()
	if len(paces.open) != 1 {
		t.Errorf("%d are open", len(paces.open))
	}
}

// What the server gives an outbox: a session without a screen has none, and a close
// says why.
func TestTheOutboxOfASocket(t *testing.T) {
	ts := newTestServer(t, nil)
	httpSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		bc := &browserConn{wsBase: wsBase{conn: conn}}
		defer ts.srv.behindAnOutbox(bc, "s1")()
		if screen, err := bc.outbox.peer.lastScreen(r.Context()); err != nil || screen != "" {
			t.Errorf("a screen of nothing: %q, %v", screen, err)
		}
		bc.outbox.peer.close(hub.CloseTooSlow, hub.CloseTooSlowReason)
	}))
	defer httpSrv.Close()
	client, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(httpSrv.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer client.CloseNow() //nolint:errcheck // test cleanup
	_, _, err = client.Read(t.Context())
	var closed websocket.CloseError
	if !errors.As(err, &closed) || closed.Code != hub.CloseTooSlow || closed.Reason != hub.CloseTooSlowReason {
		t.Errorf("closed with %v", err)
	}
}
