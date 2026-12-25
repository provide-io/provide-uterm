//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// signedInDial dials as an admin, for a socket that needs a signed-in caller.
func signedInDial() *websocket.DialOptions {
	header := http.Header{}
	for key, value := range adminHeaders() {
		header.Set(key, value)
	}
	return &websocket.DialOptions{HTTPHeader: header}
}

// A tunnel agent signs in with its own tunnel's worker token or the server's;
// where there is neither, only a signed-in caller may take the worker's place.
func TestTunnelWSAuthentication(t *testing.T) {
	const own, global = "own-token", "global-token"
	signedIn := map[string]string{"X-Subject": "alice"}
	bearer := func(token string) map[string]string { return map[string]string{"Authorization": "Bearer " + token} }
	later, elsewhere := 1e12, "203.0.113.9"
	record := func(change func(*tunnel.TokenRecord)) *tunnel.TokenRecord {
		r := &tunnel.TokenRecord{WorkerTokenHash: tunnel.HashToken(own), ShareTokenHash: tunnel.HashToken("share"), ExpiresAt: later}
		if change != nil {
			change(r)
		}
		return r
	}
	for name, tc := range map[string]struct {
		global  string
		tunnel  *tunnel.TokenRecord
		headers map[string]string
		opens   bool
	}{
		"nothing configured, nobody signed in":      {"", nil, nil, false},
		"nothing configured, an unknown token":      {"", nil, bearer(own), false},
		"nothing configured, signed in":             {"", nil, signedIn, true},
		"the tunnel's own token":                    {"", record(nil), bearer(own), true},
		"the tunnel's own token beside a global":    {global, record(nil), bearer(own), true},
		"the global token on a tunnel with its own": {global, record(nil), bearer(global), true},
		"the global token":                          {global, nil, bearer(global), true},
		"another tunnel's token":                    {"", record(nil), bearer("other"), false},
		"the tunnel's share token":                  {"", record(nil), bearer("share"), false},
		"no token for a tunnel that has one":        {"", record(nil), signedIn, false},
		"no token for a server that has one":        {global, nil, signedIn, false},
		"an expired token": {
			"", record(func(r *tunnel.TokenRecord) { r.ExpiresAt = 1 }), bearer(own), false,
		},
		"a token issued to another address": {
			"", record(func(r *tunnel.TokenRecord) { r.IssuedIP = &elsewhere }), bearer(own), false,
		},
	} {
		t.Run(name, func(t *testing.T) {
			ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
				cfg.Tunnel.IPBinding = true
				if tc.global != "" {
					deps.Hub = hub.NewTermHub(hub.TermHubConfig{
						Clock: deps.Clock, Logger: deps.Logger, OnMetric: deps.Metrics.Inc, WorkerToken: &tc.global,
					})
				}
				deps.TunnelStore = tunnel.NewMemStore()
				if tc.tunnel != nil {
					deps.TunnelStore.PutToken("t1", *tc.tunnel)
				}
			})
			httpSrv := httptest.NewServer(ts.srv.Handler())
			defer httpSrv.Close()
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			headers := http.Header{}
			for key, value := range tc.headers {
				headers.Set(key, value)
			}
			conn, resp, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(httpSrv.URL, "http")+"/tunnel/t1",
				&websocket.DialOptions{HTTPHeader: headers})
			if conn != nil {
				_ = conn.CloseNow()
			}
			if (err == nil) != tc.opens {
				t.Fatalf("opened = %v, want %v (%v)", err == nil, tc.opens, err)
			}
			if err != nil && resp.StatusCode != http.StatusUnauthorized {
				t.Errorf("refused with %d", resp.StatusCode)
			}
		})
	}
}
