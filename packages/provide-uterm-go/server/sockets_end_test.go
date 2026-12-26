//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TestSocketsAreOverWithTheServer: when Shutdown returns, whoever called it closes the
// stores, and nothing that a socket leaves behind may be written after that.
func TestSocketsAreOverWithTheServer(t *testing.T) {
	h := newWorkerWSHarness(t)
	conn := h.dial(t, t.Context(), "w1")
	left := make(chan error, 1)
	go func() {
		for {
			if _, _, err := conn.Read(context.Background()); err != nil {
				left <- err
				return
			}
		}
	}()
	waitUntil(t, time.Minute, func() bool { return h.ts.hub.Registry.Contains("w1") })
	h.ts.srv.Shutdown()
	if h.ts.hub.Registry.Contains("w1") {
		t.Error("the worker is still there")
	}
	if err := <-left; websocket.CloseStatus(err) != websocket.StatusServiceRestart {
		t.Errorf("the worker is told %v", err)
	}
}

// TestASocketThatDoesNotEnd holds the server up for as long as it waits, and no longer.
func TestASocketThatDoesNotEnd(t *testing.T) {
	var log bytes.Buffer
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Logger = slog.New(slog.NewTextHandler(&log, nil))
	})
	ts.srv.shutdownLimit = time.Millisecond
	accepted := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _, err := ts.srv.sockets.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
		}
		close(accepted)
	}))
	defer server.Close()
	conn, _, err := websocket.Dial(t.Context(), "ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.CloseNow() //nolint:errcheck // it is over
	<-accepted
	ts.srv.Shutdown()
	if !strings.Contains(log.String(), "uterm_server_sockets_do_not_end") {
		t.Errorf("nothing is said: %s", log.String())
	}
}
