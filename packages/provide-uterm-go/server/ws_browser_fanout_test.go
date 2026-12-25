//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// TestWSBrowserFanoutSendRouted drives a real browser WebSocket through the
// fanout_send dispatch path: an owned group yields a decoded fanout_result
// frame, and an unowned group is silently ignored (no frame, socket stays live).
func TestWSBrowserFanoutSendRouted(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("fo", "admin1", "public")

	// A group owned by admin1 (the browser principal) with two unconnected
	// workers, so Send resolves quickly with all-failed results.
	if _, err := ts.srv.fanout.CreateGroup(&fanout.Group{
		GroupID: "grp", Name: "g", WorkerIDs: []string{"wx", "wy"},
		Mode: "parallel", QuiesceMS: 20, MaxResponseMS: 50, DivergenceThreshold: 0.8,
	}, "admin1"); err != nil {
		t.Fatalf("create owned group: %v", err)
	}
	// A group owned by someone else — admin1 must not be able to fan-out to it.
	if _, err := ts.srv.fanout.CreateGroup(&fanout.Group{
		GroupID: "other", Name: "o", WorkerIDs: []string{"wz"},
		Mode: "parallel", QuiesceMS: 20, MaxResponseMS: 50, DivergenceThreshold: 0.8,
	}, "bob"); err != nil {
		t.Fatalf("create other group: %v", err)
	}

	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	wsBase := "ws" + strings.TrimPrefix(httpSrv.URL, "http")
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()

	bc := dialBrowser(t, ctx, wsBase+"/ws/browser/fo/term", "admin1", "admin")
	defer func() { _ = bc.conn.Close(websocket.StatusNormalClosure, "") }()
	bc.waitFrame(t, "hello", 5*time.Second)

	// Owned group → fanout_result with the two failed workers.
	bc.send(t, ctx, map[string]any{"type": "fanout_send", "group_id": "grp", "data": "uptime\n"})
	res := bc.waitFrame(t, "fanout_result", 5*time.Second)
	if res["group_id"] != "grp" {
		t.Fatalf("fanout_result group_id = %v", res["group_id"])
	}
	failed := res["failed_sessions"].([]any)
	if len(failed) != 2 {
		t.Fatalf("failed_sessions = %v, want 2", failed)
	}
	results := res["results"].([]any)
	if len(results) != 2 {
		t.Fatalf("results len = %d, want 2", len(results))
	}

	// Unowned group → NO fanout_result. Send it, then a ping; a pong must arrive
	// with no intervening fanout_result frame.
	bc.send(t, ctx, map[string]any{"type": "fanout_send", "group_id": "other", "data": "rm\n"})
	bc.send(t, ctx, map[string]any{"type": "ping"})
	deadline := time.After(5 * time.Second)
	for {
		select {
		case f := <-bc.frames:
			if f["type"] == "fanout_result" {
				t.Fatal("unowned fanout_send must not produce a fanout_result")
			}
			if f["type"] == "pong" {
				return // socket alive, no fanout_result seen
			}
		case <-deadline:
			t.Fatal("timed out waiting for pong after unowned fanout_send")
		}
	}
}

func TestWSBrowserFanoutSendRequiresGlobalAdminWithoutWorkerInput(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("fo-view", "scoped1", "public")
	worker := ts.setupWorker(t, "fanout-target")
	if _, err := ts.srv.fanout.CreateGroup(&fanout.Group{
		GroupID: "viewer-group", Name: "g", WorkerIDs: []string{"fanout-target"},
		Mode: "parallel", QuiesceMS: 20, MaxResponseMS: 50, DivergenceThreshold: 0.8,
	}, "scoped1"); err != nil {
		t.Fatalf("create scoped-admin group: %v", err)
	}

	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	callers := []struct {
		name    string
		headers http.Header
	}{
		{name: "viewer", headers: http.Header{"X-Subject": {"view1"}, "X-Role": {"viewer"}}},
		{name: "operator", headers: http.Header{"X-Subject": {"op1"}, "X-Role": {"operator"}}},
		{name: "session-scoped-admin", headers: http.Header{
			"X-Subject": {"scoped1"}, "X-Role": {"admin"}, "X-Admin-Session-Scope": {"fo-view"},
		}},
	}
	for _, caller := range callers {
		t.Run(caller.name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			bc := dialBrowserWithHeaders(t, ctx, "ws"+strings.TrimPrefix(httpSrv.URL, "http")+"/ws/browser/fo-view/term", caller.headers)
			defer func() { _ = bc.conn.Close(websocket.StatusNormalClosure, "") }()
			bc.waitFrame(t, "hello", 5*time.Second)

			worker.mu.Lock()
			before := len(worker.sent)
			worker.mu.Unlock()
			bc.send(t, ctx, map[string]any{"type": "fanout_send", "group_id": "viewer-group", "data": "id\n"})
			errFrame := bc.waitFrame(t, "error", 5*time.Second)
			if !strings.Contains(errFrame["message"].(string), "admin role required") {
				t.Fatalf("error frame = %#v", errFrame)
			}
			worker.mu.Lock()
			after := len(worker.sent)
			worker.mu.Unlock()
			if after != before {
				t.Fatalf("non-admin fanout wrote %d worker frames", after-before)
			}
		})
	}
}

// A group or a command that is no text is refused, and nothing is looked up or
// sent; one that is missing is an empty one, which nobody has.
func TestWSBrowserFanoutSendTakesOnlyText(t *testing.T) {
	d := newDashboard(t, nil)
	if _, err := d.srv.fanout.CreateGroup(&fanout.Group{
		GroupID: "grp", Name: "g", WorkerIDs: []string{"wx"},
		Mode: "parallel", QuiesceMS: 20, MaxResponseMS: 50, DivergenceThreshold: 0.8,
	}, "admin1"); err != nil {
		t.Fatal(err)
	}
	browser := func() *browserClient { // a new one each time: what one may send is limited
		b := d.browser("admin1")
		b.waitFrame(t, "presence_sync", 5*time.Second)
		return b
	}
	for _, value := range []any{nil, 5, true, []any{"grp"}, map[string]any{"a": "grp"}} {
		b := browser()
		for field, msg := range map[string]map[string]any{
			"group_id": {"type": "fanout_send", "group_id": value, "data": value},
			"data":     {"type": "fanout_send", "group_id": "grp", "data": value},
		} {
			said, last := d.does(b, msg)
			if len(said) != 1 || last["type"] != "error" || last["message"] != field+" must be a string" {
				t.Errorf("%v: %v, %v", msg, said, last)
			}
		}
	}
	if said, _ := d.does(browser(), map[string]any{"type": "fanout_send", "data": "id\n"}); len(said) != 0 {
		t.Errorf("without a group: %v", said)
	}
}

// TestSocketSendsAreAudited replays fanout_routes_golden § audit_over_socket: a send
// over a browser's socket leaves the record of the same send over HTTP.
func TestSocketSendsAreAudited(t *testing.T) {
	type record struct {
		Event     string `json:"action"`
		Principal string
		SourceIP  string `json:"source_ip"`
		Detail    map[string]any
	}
	var row struct {
		Data    string
		Records []struct {
			Event  string
			Detail map[string]any
		}
	}
	decodeCorpus(t, "fanout_routes", "audit_over_socket", &row)
	var log bytes.Buffer
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Audit = audit.NewTrail(slog.New(slog.NewJSONHandler(&log, nil)))
	})
	ts.reg.add("fo", "admin1", "public")
	groupID := row.Records[0].Detail["group_id"].(string)
	if _, err := ts.srv.fanout.CreateGroup(&fanout.Group{
		GroupID: groupID, WorkerIDs: []string{"wx"}, Mode: "parallel", QuiesceMS: 1, MaxResponseMS: 1,
	}, "admin1"); err != nil {
		t.Fatal(err)
	}
	base, stop := wsServer(t, ts)
	defer stop()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	browser := dialBrowser(t, ctx, base+"/ws/browser/fo/term", "admin1", "admin")
	defer func() { _ = browser.conn.CloseNow() }()
	browser.waitFrame(t, "hello", 5*time.Second)

	browser.send(t, ctx, map[string]any{"type": "fanout_send", "group_id": groupID, "data": row.Data})
	sendID := browser.waitFrame(t, "fanout_result", 5*time.Second)["send_id"]
	var got record
	if err := json.Unmarshal(log.Bytes(), &got); err != nil {
		t.Fatalf("logged %q: %v", log.String(), err)
	}
	want := row.Records[0]
	want.Detail["send_id"] = sendID
	if got.Event != want.Event || got.Principal != "admin1" || got.SourceIP != "127.0.0.1" || !reflect.DeepEqual(got.Detail, want.Detail) {
		t.Errorf("recorded %+v, want %+v", got, want)
	}
}
