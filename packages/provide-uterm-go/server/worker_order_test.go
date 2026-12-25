//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bufio"
	"context"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
)

// lateUpgrade answers the upgrade of a connection, and has the server do nothing
// more with it before go is closed.
type lateUpgrade struct {
	http.ResponseWriter
	answered chan struct{}
	goOn     chan struct{}
}

func (w *lateUpgrade) Hijack() (net.Conn, *bufio.ReadWriter, error) {
	conn, rw, err := http.NewResponseController(w.ResponseWriter).Hijack() // which sends the answer
	close(w.answered)
	<-w.goOn
	return conn, rw, err
}

// A worker that connects again is the worker, even if the server comes to its
// older connection only afterwards. The older one is told goodbye, as one that is
// replaced is.
func TestAnOlderConnectionDoesNotDisplaceANewerOne(t *testing.T) {
	for _, path := range []string{"/ws/worker/w1/term", "/tunnel/w1"} {
		ts := newTestServer(t, nil)
		ts.reg.add("w1", "admin1", "public")
		ts.srv.MarkReady()
		late := &lateUpgrade{answered: make(chan struct{}), goOn: make(chan struct{})}
		var first atomic.Bool
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if first.CompareAndSwap(false, true) {
				late.ResponseWriter = w
				w = late
			}
			ts.srv.Handler().ServeHTTP(w, r)
		}))
		defer server.Close()
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		defer cancel()
		dial := func() *websocket.Conn {
			t.Helper()
			conn, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(server.URL, "http")+path, nil)
			if err != nil {
				t.Fatal(err)
			}
			return conn
		}
		olds := make(chan *websocket.Conn)
		go func() { olds <- dial() }()
		<-late.answered
		newer := dial()
		defer func() { _ = newer.CloseNow() }()
		waitUntil(t, 5*time.Second, func() bool { return ts.hub.HasWorkerSocket("w1") })
		close(late.goOn)
		older := <-olds
		defer func() { _ = older.CloseNow() }()

		ends := func(conn *websocket.Conn) error {
			for {
				if _, _, err := conn.Read(ctx); err != nil {
					return err
				}
			}
		}
		if err := ends(older); websocket.CloseStatus(err) != websocket.StatusNormalClosure {
			t.Errorf("%s: the older connection ended with %v", path, err)
		}
		go func() { _, _ = ts.hub.DisconnectWorker(ctx, "w1") }() // waits for the worker's goodbye
		if err := ends(newer); websocket.CloseStatus(err) != websocket.StatusNormalClosure {
			t.Errorf("%s: the newer connection is not the worker: %v", path, err)
		}
	}
}

// A worker that comes back while a REST lease on it lives is let in, and what the
// lease's holder types reaches it.
func TestAWorkerThatComesBackServesTheLease(t *testing.T) {
	for _, path := range []string{"/ws/worker/w1/term", "/tunnel/w1"} {
		ts := newTestServer(t, nil)
		before := ts.setupWorker(t, "w1")
		made := ts.do("POST", "/worker/w1/hijack/acquire", `{}`, adminHeaders())
		lease := decode(t, made.Body.Bytes())["hijack_id"].(string)
		base, stop := wsServer(t, ts)
		defer stop()
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		defer cancel()
		worker, _, err := websocket.Dial(ctx, base+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = worker.CloseNow() }()
		waitUntil(t, 5*time.Second, func() bool { return !ts.hub.IsActiveWorker(ctx, "w1", before) })
		const typed = "still mine"
		rec := ts.do("POST", "/worker/w1/hijack/"+lease+"/send", `{"keys": "`+typed+`"}`, adminHeaders())
		if rec.Code != http.StatusOK {
			t.Fatalf("%s: %d %s", path, rec.Code, rec.Body)
		}
		for {
			_, raw, err := worker.Read(ctx)
			if err != nil {
				t.Fatalf("%s: %v", path, err)
			}
			if strings.Contains(string(raw), typed) {
				break
			}
		}
	}
}
