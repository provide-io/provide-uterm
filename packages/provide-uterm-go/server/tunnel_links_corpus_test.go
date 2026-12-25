//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

// tunnelledServer has two private sessions of alice's; s1 is shared by a tunnel
// whose links are the words share and control, and has a worker.
func tunnelledServer(t *testing.T) *testServer {
	t.Helper()
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Recording = recording.NewInMemoryStore()
		webhooks := NewWebhookRegistry(WebhookOptions{Logger: quietLogger(), EventBus: deps.Hub.EventBus()})
		t.Cleanup(webhooks.Shutdown)
		deps.Webhooks = webhooks
	})
	ts.srv.MarkReady()
	ts.setupWorker(t, "s1")
	ts.reg.add("s1", "alice", "private")
	ts.reg.add("s2", "alice", "private")
	ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{
		ControlTokenHash: tunnel.HashToken("control"), ShareTokenHash: tunnel.HashToken("share"), ExpiresAt: farFuture,
	})
	return ts
}

// linkHeaders are those of somebody who signed in as who, which may be nobody,
// and holds link, which may be none.
func linkHeaders(who map[string]string, link string) map[string]string {
	headers := map[string]string{"X-Subject": who["x-uterm-principal"], "X-Role": who["x-uterm-role"]}
	if link != "" {
		headers["Cookie"] = "uterm_tunnel_s1=" + link
	}
	return headers
}

// TestTunnelLinksCorpus replays security_requests_golden § tunnel_links: a
// tunnel's link is for the terminal of its session, and what is not the
// terminal's is judged by who the caller is.
func TestTunnelLinksCorpus(t *testing.T) {
	var corpus struct {
		Requests []struct {
			Method, Path string
			Body         json.RawMessage
		}
		Cases []struct {
			Link, Role string
			Who        map[string]string
			Statuses   []int
		}
	}
	decodeCorpus(t, "security_requests", "tunnel_links", &corpus)
	if len(corpus.Requests) == 0 || len(corpus.Cases) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range corpus.Cases {
		headers := linkHeaders(row.Who, row.Link)
		name := row.Link + " " + row.Who["x-uterm-principal"] + " " + row.Who["x-uterm-role"]
		for i, request := range corpus.Requests {
			ts := tunnelledServer(t)
			path := request.Path
			if strings.Contains(path, "{lease}") {
				made := ts.do("POST", "/worker/s1/hijack/acquire", `{}`, adminHeaders())
				path = strings.Replace(path, "{lease}", decode(t, made.Body.Bytes())["hijack_id"].(string), 1)
			}
			body := string(request.Body)
			if body == "null" {
				body = ""
			}
			if rec := ts.do(request.Method, path, body, headers); rec.Code != row.Statuses[i] {
				t.Errorf("%s: %s %s %s is %d %s, want %d", name, request.Method, path, body, rec.Code, rec.Body, row.Statuses[i])
			}
		}
		if role := browserRoleOf(t, tunnelledServer(t), headers); role != row.Role {
			t.Errorf("%s: the socket's role is %q, want %q", name, role, row.Role)
		}
	}
}

// browserRoleOf is the role that a browser's socket on s1 gets, "" if it gets none.
func browserRoleOf(t *testing.T, ts *testServer, headers map[string]string) string {
	t.Helper()
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	header := http.Header{}
	for name, value := range headers {
		header.Set(name, value)
	}
	conn, _, err := websocket.Dial(ctx, base+"/ws/browser/s1/term", &websocket.DialOptions{HTTPHeader: header})
	if err != nil {
		return ""
	}
	defer func() { _ = conn.CloseNow() }()
	browser := newBrowserClient(ctx, conn)
	role, _ := browser.waitFrame(t, "hello", 5*time.Second)["role"].(string)
	return role
}

// A link is no way to anything else over its socket, such as a fan-out.
func TestALinkSendsNoFanout(t *testing.T) {
	ts := tunnelledServer(t)
	made := ts.do("POST", "/api/fanout/groups", `{"worker_ids": ["s1"]}`, adminHeaders())
	group := decode(t, made.Body.Bytes())["group_id"]
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	header := http.Header{"Cookie": {"uterm_tunnel_s1=control"}}
	browser := dialBrowserWithHeaders(t, ctx, base+"/ws/browser/s1/term", header)
	defer func() { _ = browser.conn.CloseNow() }()
	browser.send(t, ctx, map[string]any{"type": "fanout_send", "group_id": group, "data": "x"})
	if said := browser.waitFrame(t, "error", 5*time.Second)["message"]; said != "global admin role required" {
		t.Errorf("answered %v", said)
	}
}

// What somebody acquires by a link is theirs if they signed in, and not anybody's
// who holds the link.
func TestALeaseTakenByALinkIsWhoseTookIt(t *testing.T) {
	ts := tunnelledServer(t)
	bob := linkHeaders(map[string]string{"x-uterm-principal": "bob", "x-uterm-role": "viewer"}, "control")
	made := ts.do("POST", "/worker/s1/hijack/acquire", `{"owner": "me"}`, bob)
	release := "/worker/s1/hijack/" + decode(t, made.Body.Bytes())["hijack_id"].(string) + "/release"
	if rec := ts.do("POST", release, `{}`, linkHeaders(nil, "control")); rec.Code != http.StatusForbidden {
		t.Errorf("released by another: %d", rec.Code)
	}
	if rec := ts.do("POST", release, `{}`, bob); rec.Code != http.StatusOK {
		t.Errorf("released by bob: %d %s", rec.Code, rec.Body)
	}
}
