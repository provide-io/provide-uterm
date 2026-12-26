//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package gateway

import (
	"context"
	"crypto/tls"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/coder/websocket"
)

// redirecting answers the first request with status and a Location, and would take
// any later one. Its second value counts the requests that brought the token.
func redirecting(t *testing.T, status int) (*httptest.Server, *atomic.Int32) {
	t.Helper()
	asked := new(atomic.Int32)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer named" {
			t.Errorf("a request without the token, for %s", r.URL)
		}
		if asked.Add(1) > 1 {
			if conn, err := websocket.Accept(w, r, nil); err == nil {
				_ = conn.CloseNow()
			}
			return
		}
		w.Header().Set("Location", "/elsewhere")
		w.WriteHeader(status)
	}))
	t.Cleanup(server.Close)
	return server, asked
}

// The token on a handshake is for the server that was named, so a redirect is a
// failure that says its status and not where it led.
func TestAPumpTakesARedirectForAFailure(t *testing.T) {
	for _, status := range []int{301, 302, 303, 307, 308} {
		server, asked := redirecting(t, status)
		cfg := basePumpConfig(&controlState{})
		cfg.header = http.Header{"Authorization": {"Bearer named"}}
		if status > 302 { // with TLS settings of its own it is another client
			cfg.tlsConfig = &tls.Config{MinVersion: tls.VersionTLS12}
		}
		_, err := pumpOnce(context.Background(), server.URL, cfg)
		if err == nil || !strings.Contains(err.Error(), strconv.Itoa(status)) ||
			strings.Contains(err.Error(), "elsewhere") || asked.Load() != 1 {
			t.Errorf("%d: %v after %d requests", status, err, asked.Load())
		}
	}
}
