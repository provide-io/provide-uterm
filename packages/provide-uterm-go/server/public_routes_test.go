//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"
	"net/http/httptest"
	"regexp"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// refusals is routeaccess_golden.json § server by route, wildcards unnamed: the
// status that a caller without credentials gets from the reference.
func refusals(t *testing.T) map[string]int {
	t.Helper()
	var rows []struct {
		Method, Path string
		Status       int
	}
	decodeCorpus(t, "routeaccess", "server", &rows)
	out := map[string]int{}
	for _, row := range rows {
		out[routeKey(row.Method, row.Path)] = row.Status
	}
	return out
}

func routeKey(method, path string) string {
	return method + " " + regexp.MustCompile(`\{[^}]*\}`).ReplaceAllString(path, "{}")
}

// wantedOf is what the caller of an example gets. A route that the reference does
// not have is refused.
func wantedOf(refused map[string]int, example routetable.Example, handshake bool) int {
	_, path, hasMethod := strings.Cut(example.Pattern, " ")
	if !hasMethod {
		path = example.Pattern
	}
	if strings.HasSuffix(path, "/") { // everything below
		path += "{}"
	}
	path = strings.TrimSuffix(path, "{$}")
	if status, isSocket := refused[routeKey("WS", path)]; isSocket && handshake {
		return status
	}
	if status, known := refused[routeKey(example.Method, path)]; known {
		return status
	}
	return http.StatusUnauthorized
}

// wronglyAnswered returns the routes of srv that answer a caller without
// credentials otherwise than they should, to a request or to a handshake.
func wronglyAnswered(t *testing.T, srv *Server, refused map[string]int, name string) []string {
	t.Helper()
	var wrong []string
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
			if want := wantedOf(refused, example, headers.Get("Upgrade") != ""); answer.Code != want {
				wrong = append(wrong, example.Pattern)
				t.Logf("%s %s: %d, want %d", example.Method, example.Path, answer.Code, want)
			}
		}
	}
	slices.Sort(wrong)
	return slices.Compact(wrong)
}

// Every route and every WebSocket answers a caller without credentials as the
// reference does, and refuses them where the reference has no such route.
func TestRouteAccessCorpus(t *testing.T) {
	refused := refusals(t)
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, OnMetric: deps.Metrics.Inc})
		deps.FrontendDir = t.TempDir()
		cfg.Auth.Gateways = []serverconfig.GatewayConfig{{ID: "office", PublicKey: officeKey(t).Public}}
	})
	const session = "s1"
	ts.reg.add(session, "alice", "public") // there is one, so that no 404 stands in for a refusal
	ts.srv.MarkReady()
	if wrong := wronglyAnswered(t, ts.srv, refused, session); len(wrong) != 0 {
		t.Errorf("answered otherwise than by the reference: %q", wrong)
	}
	ts.srv.routes.HandleFunc("GET /api/new/{id}", ts.srv.handleHealthz)
	if wrong := wronglyAnswered(t, ts.srv, refused, session); !slices.Equal(wrong, []string{"GET /api/new/{id}"}) {
		t.Errorf("a new route that anybody may use goes unnoticed: %q", wrong)
	}
}
