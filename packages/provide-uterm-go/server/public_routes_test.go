//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"maps"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// publicRoutes is everything that somebody without credentials may ask for, and
// why. A new route is not in it, and has to refuse them.
var publicRoutes = map[string]string{
	"GET /healthz":        "says that the server runs",
	"GET /readyz":         "says that it has started",
	"GET /api/health":     "says its version and features, for a load balancer",
	"GET /_terminal/":     "the frontend's scripts and styles, which are published anyway",
	"GET /s/{session_id}": "takes an invite, and sends whoever has none to a page that refuses them",
}

// meteredRoutes are public too, unless security.metrics_require_auth is set.
var meteredRoutes = []string{"GET /api/metrics", "GET /api/metrics/prometheus"}

// openRoutes returns the routes of srv that answer a caller without credentials
// with something else than 401 or 403, be it to a request or to a handshake.
func openRoutes(t *testing.T, srv *Server, name string) []string {
	t.Helper()
	var open []string
	for _, example := range srv.routes.Examples(name) {
		for _, headers := range []http.Header{
			{"Content-Type": {"application/json"}},
			{
				"Connection": {"Upgrade"}, "Upgrade": {"websocket"},
				"Sec-Websocket-Version": {"13"}, "Sec-Websocket-Key": {"MDEyMzQ1Njc4OWFiY2RlZg=="},
			},
		} {
			// An event stream that is open does not end by itself.
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			request := httptest.NewRequestWithContext(ctx, example.Method, example.Path, strings.NewReader("{}"))
			request.Header = headers
			answer := httptest.NewRecorder()
			srv.Handler().ServeHTTP(answer, request)
			cancel()
			if answer.Code != http.StatusUnauthorized && answer.Code != http.StatusForbidden {
				open = append(open, example.Pattern)
			}
		}
	}
	slices.Sort(open)
	return slices.Compact(open)
}

// Every route and every WebSocket refuses a caller without credentials, unless
// it is listed as public.
func TestOnlyPublicRoutesAnswerWithoutCredentials(t *testing.T) {
	frontend := t.TempDir()
	if err := os.WriteFile(filepath.Join(frontend, "app.js"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, metricsRequireAuth := range []bool{false, true} {
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			cfg.Security.MetricsRequireAuth = metricsRequireAuth
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, OnMetric: deps.Metrics.Inc})
			deps.FrontendDir = frontend
		})
		const session = "s1"
		ts.reg.add(session, "alice", "public") // there is one, so that no 404 stands in for a refusal
		ts.srv.MarkReady()

		public := slices.Collect(maps.Keys(publicRoutes))
		if !metricsRequireAuth {
			public = append(public, meteredRoutes...)
		}
		slices.Sort(public)
		if open := openRoutes(t, ts.srv, session); !slices.Equal(open, public) {
			t.Errorf("answered without credentials:\n%q\nlisted as public:\n%q", open, public)
		}

		ts.srv.routes.HandleFunc("GET /api/new/{id}", ts.srv.handleHealthz)
		if open := openRoutes(t, ts.srv, session); !slices.Contains(open, "GET /api/new/{id}") {
			t.Error("a new route that anybody may use goes unnoticed")
		}
	}
}
