//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// endingWorker is a worker whose session ends when ended is closed.
type endingWorker struct {
	mockWorker
	ended chan struct{}
}

func (w *endingWorker) Ended() <-chan struct{} { return w.ended }

// hubEnd is a hub that says what a worker sent and how each connection of it ended.
func hubEnd(t *testing.T) (url string, received chan string, ends chan error) {
	t.Helper()
	received, ends = make(chan string, 100), make(chan error, 10)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		for {
			_, message, err := c.Read(r.Context())
			if err != nil {
				ends <- err
				return
			}
			received <- string(message)
		}
	}))
	t.Cleanup(server.Close)
	return server.URL, received, ends
}

func soon[T any](t *testing.T, from <-chan T, what string) T {
	t.Helper()
	select {
	case got := <-from:
		return got
	case <-time.After(5 * time.Second):
		t.Fatalf("no %s", what)
		panic("unreachable")
	}
}

// When the program ends, the hub gets all it printed and its last screen, and the
// connection ends in order. The bridge does not come back, and says why.
func TestABridgeEndsWithItsSession(t *testing.T) {
	for name, onRequest := range map[string]bool{"its own screen": false, "somebody else's": true} {
		url, received, ends := hubEnd(t)
		session := &mockSession{snapshot: map[string]any{"screen": "the last screen"}}
		worker := &endingWorker{mockWorker: mockWorker{session: session}, ended: make(chan struct{})}
		observer, gaveUp := &endedWith{}, make(chan error, 2)
		b := New(Config{
			Worker: worker, WorkerID: "w", ManagerURL: url, Observer: observer, ScreensOnRequest: onRequest,
			GaveUp: func(why error) { gaveUp <- why },
		})
		b.pushDelay = time.Hour
		b.Start(t.Context())
		if hello := soon(t, received, "hello"); !strings.Contains(hello, "worker_hello") {
			t.Fatalf("%s: %q", name, hello)
		}
		session.fire(map[string]any{}, []byte("bye"))
		close(worker.ended)
		if said := soon(t, received, "output"); said != "bye" {
			t.Errorf("%s: %q", name, said)
		}
		if !onRequest {
			if screen := soon(t, received, "screen"); !strings.Contains(screen, "the last screen") {
				t.Errorf("%s: %q", name, screen)
			}
		}
		if end := soon(t, ends, "end"); websocket.CloseStatus(end) != websocket.StatusNormalClosure {
			t.Errorf("%s: %v", name, end)
		}
		if why := soon(t, gaveUp, "reason"); !errors.Is(why, ErrUpstreamEnded) {
			t.Errorf("%s: %v", name, why)
		}
		b.Stop()
		if len(observer.errs) != 1 || observer.errs[0] != nil || len(gaveUp) > 0 || len(received) > 0 {
			t.Errorf("%s: attempts %v, %d more reasons, %d more messages", name, observer.errs, len(gaveUp), len(received))
		}
	}
}

// A session that ends while the hub is away is not kept for it.
func TestABridgeDoesNotWaitForAHubWithoutASession(t *testing.T) {
	gone := httptest.NewServer(nil)
	gone.Close()
	worker := &endingWorker{ended: make(chan struct{})}
	gaveUp := make(chan error, 1)
	b := New(Config{Worker: worker, WorkerID: "w", ManagerURL: gone.URL, GaveUp: func(why error) { gaveUp <- why }})
	b.reconnectBackoff = []time.Duration{time.Hour}
	b.Start(t.Context())
	defer b.Stop()
	select {
	case why := <-gaveUp:
		t.Fatalf("gave up: %v", why)
	case <-time.After(50 * time.Millisecond):
	}
	close(worker.ended)
	if why := soon(t, gaveUp, "reason"); !errors.Is(why, ErrUpstreamEnded) {
		t.Error(why)
	}
}

// A hub that refuses the worker is not asked again.
func TestABridgeSaysThatItWasRefused(t *testing.T) {
	refusing := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusForbidden)
	}))
	defer refusing.Close()
	gaveUp := make(chan error, 1)
	b := New(Config{
		Worker: &mockWorker{}, WorkerID: "w", ManagerURL: refusing.URL, GaveUp: func(why error) { gaveUp <- why },
	})
	b.Start(t.Context())
	if why := soon(t, gaveUp, "reason"); why == nil || !strings.Contains(why.Error(), "403") {
		t.Error(why)
	}
	b.Stop()
}

// A hub that has another worker under the id by now is not asked again either.
func TestABridgeSaysThatItWasReplaced(t *testing.T) {
	asked := new(atomic.Int32)
	hub := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked.Add(1)
		if conn, err := websocket.Accept(w, r, nil); err == nil {
			_ = conn.Close(WorkerReplacedCloseCode, WorkerReplacedReason)
		}
	}))
	defer hub.Close()
	gaveUp := make(chan error, 1)
	b := New(Config{Worker: &mockWorker{}, WorkerID: "w", ManagerURL: hub.URL, GaveUp: func(why error) { gaveUp <- why }})
	b.Start(t.Context())
	defer b.Stop()
	if why := soon(t, gaveUp, "reason"); !errors.Is(why, ErrReplaced) || asked.Load() != 1 {
		t.Errorf("%v after %d attempts", why, asked.Load())
	}
}

// The end of a session does not wait behind a connection that takes nothing.
func TestTheEndDoesNotOutliveItsConnection(t *testing.T) {
	b := New(Config{Worker: &endingWorker{}, WorkerID: "w"})
	b.sendQ = make(chan queuedFrame)
	ended := make(chan struct{})
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan struct{})
	close(ended)
	go func() { b.endLoop(ctx, ended); close(done) }()
	cancel()
	soon(t, done, "return")
}

// A connection may be over before the session is.
func TestTheConnectionMayEndFirst(t *testing.T) {
	b := New(Config{Worker: &endingWorker{}, WorkerID: "w"})
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	b.endLoop(ctx, make(chan struct{}))
	if len(b.sendQ) > 0 {
		t.Error("the session has not ended")
	}
}
