//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// rmSudoGate is the input policy of the corpus: it denies a command with rm in
// it, holds one with sudo and allows the rest.
type rmSudoGate struct{}

func (rmSudoGate) InterceptInput(_ context.Context, data string, pc hub.PolicyContext) (hub.PolicyDecision, error) {
	switch {
	case pc.ClientID != "alice":
		return hub.PolicyDecision{}, errors.New("asked about " + pc.ClientID)
	case strings.Contains(data, "rm"):
		return hub.PolicyDecision{Action: "deny"}, nil
	case strings.Contains(data, "sudo"):
		return hub.PolicyDecision{Action: "hold", TimeoutS: 60}, nil
	}
	return hub.AllowDecision(), nil
}

// inputPolicyServer has worker w1, and gate for its input policy.
func inputPolicyServer(t *testing.T, gate hub.PolicyGate) (*testServer, *fakeWorkerWS) {
	t.Helper()
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			Clock: deps.Clock, PolicyGate: gate, OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
		})
	})
	return ts, ts.setupWorker(t, "w1")
}

func sendKeys(t *testing.T, ts *testServer, lease, keys string) *httptest.ResponseRecorder {
	t.Helper()
	body, err := json.Marshal(map[string]any{"keys": keys})
	if err != nil {
		t.Fatal(err)
	}
	return ts.do("POST", "/worker/w1/hijack/"+lease+"/send", string(body), as("alice", "admin"))
}

// typed is the terminal data the worker was sent.
func (f *fakeWorkerWS) typed(t *testing.T) string {
	t.Helper()
	f.mu.Lock()
	defer f.mu.Unlock()
	var out strings.Builder
	for _, payload := range f.sent {
		chunks, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(payload)
		if err != nil {
			t.Fatal(err)
		}
		for _, chunk := range chunks {
			if data, ok := chunk.(controlchannel.DataChunk); ok {
				out.WriteString(data.Data)
			}
		}
	}
	return out.String()
}

// TestHijackSendPolicyCorpus: whoever holds a REST lease types what the input
// policy lets a browser type, and no more.
func TestHijackSendPolicyCorpus(t *testing.T) {
	var rows []struct {
		Name  string
		Steps []struct {
			Action, Keys, Typed string
			Status              int
			Answer              map[string]any
			Delivered           bool
		}
	}
	decodeCorpus(t, "security_requests", "hijack_send_policy", &rows)
	if len(rows) == 0 {
		t.Fatal("no rows")
	}
	for _, row := range rows {
		ts, worker := inputPolicyServer(t, rmSudoGate{})
		lease := acquireLease(t, ts, "w1", as("alice", "admin"))
		for i, step := range row.Steps {
			switch step.Action {
			case "send":
				rec := sendKeys(t, ts, lease, step.Keys)
				answer := map[string]any{}
				for key, value := range decode(t, rec.Body.Bytes()) {
					switch key {
					case "ok", "status", "error", "sent":
						answer[key] = value
					}
				}
				if rec.Code != step.Status || !reflect.DeepEqual(answer, step.Answer) {
					t.Errorf("%s, step %d: %d %v, want %d %v", row.Name, i, rec.Code, answer, step.Status, step.Answer)
				}
			case "retake":
				releaseLeaseHook(t, ts, "w1", lease)()
				lease = acquireLease(t, ts, "w1", as("alice", "admin"))
			default:
				pending := ts.hub.Approvals.PendingApprovals()
				if len(pending) != 1 {
					t.Fatalf("%s, step %d: pending %v", row.Name, i, pending)
				}
				want := http.StatusOK
				if !step.Delivered {
					want = http.StatusConflict
				}
				rec := ts.do("POST", "/api/approvals/"+pending[0].ID+"/"+step.Action, "", as("bob", "admin"))
				if rec.Code != want {
					t.Errorf("%s, step %d: %s: %d %s", row.Name, i, step.Action, rec.Code, rec.Body)
				}
			}
			if typed := worker.typed(t); typed != step.Typed {
				t.Errorf("%s, step %d: typed %q, want %q", row.Name, i, typed, step.Typed)
			}
		}
	}
}

type gateFunc func() (hub.PolicyDecision, error)

func (f *gateFunc) InterceptInput(context.Context, string, hub.PolicyContext) (hub.PolicyDecision, error) {
	return (*f)()
}

// The answers the corpus has no row for.
func TestHijackSendPolicyRefusals(t *testing.T) {
	allow := func() (hub.PolicyDecision, error) { return hub.AllowDecision(), nil }
	for _, row := range []struct {
		name, keys string
		gate       func(ts *testServer, lease string) gateFunc
		code       int
		told       string
	}{
		{"an id that is taken", "ls\n", func(ts *testServer, _ string) gateFunc {
			taken := "taken"
			ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: taken, Status: hub.ApprovalPending, ExpiresAt: ts.srv.clock.Wall() + 60})
			return func() (hub.PolicyDecision, error) {
				return hub.PolicyDecision{Action: "hold", RequestID: &taken, TimeoutS: 60}, nil
			}
		}, http.StatusConflict, "Approval request ID collision."},
		{"a policy that fails", "ls\n", func(*testServer, string) gateFunc {
			return func() (hub.PolicyDecision, error) { return hub.PolicyDecision{}, errors.New("secret detail") }
		}, http.StatusInternalServerError, inputPolicyFailed},
		{"a line longer than the buffer", strings.Repeat("x", 9000), func(ts *testServer, lease string) gateFunc {
			for range 4 {
				if rec := sendKeys(t, ts, lease, strings.Repeat("x", 9000)); rec.Code != http.StatusAccepted {
					t.Fatal(rec.Code, rec.Body)
				}
			}
			return allow
		}, http.StatusBadRequest, "Input too long."},
		{"a lease that ends meanwhile", "l", func(ts *testServer, lease string) gateFunc {
			return func() (hub.PolicyDecision, error) {
				releaseLeaseHook(t, ts, "w1", lease)()
				return hub.AllowDecision(), nil
			}
		}, http.StatusNotFound, "Invalid or expired hijack session."},
	} {
		gate := gateFunc(allow)
		ts, _ := inputPolicyServer(t, &gate)
		lease := acquireLease(t, ts, "w1", as("alice", "admin"))
		gate = row.gate(ts, lease)
		rec := sendKeys(t, ts, lease, row.keys)
		if told := decode(t, rec.Body.Bytes())["error"]; rec.Code != row.code || told != row.told {
			t.Errorf("%s: %d %v, want %d %s", row.name, rec.Code, told, row.code, row.told)
		}
	}
}

// gatedBrowser is alice's browser, holding w1.
func gatedBrowser(t *testing.T, ctx context.Context, ts *testServer) *browserClient {
	t.Helper()
	ts.srv.MarkReady()
	web := httptest.NewServer(ts.srv.Handler())
	t.Cleanup(web.Close)
	browser := dialBrowser(t, ctx, "ws"+strings.TrimPrefix(web.URL, "http")+"/ws/browser/w1/term", "alice", "admin")
	t.Cleanup(func() { _ = browser.conn.CloseNow() })
	browser.send(t, ctx, map[string]any{"type": "hijack_request"})
	browser.waitFrameWhere(t, "hijack_state", 5*time.Second, func(f map[string]any) bool { return f["owner"] == "me" })
	return browser
}

// A browser's input is judged a command line at a time, however it comes in.
func TestBrowserInputIsJudgedByTheLine(t *testing.T) {
	ts, worker := inputPolicyServer(t, rmSudoGate{})
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	browser := gatedBrowser(t, ctx, ts)
	for _, step := range []struct {
		data, typed, told string
	}{
		{"r", "", ""},
		{"m", "", ""},
		{" x\n", "", "Command part blocked by policy: rm x\n"},
		{"l", "", ""},
		{"s\n", "ls\n", ""},
		{"pwd; rm y\n", "ls\n", "Command part blocked by policy: rm y"},
	} {
		browser.send(t, ctx, map[string]any{"type": "input", "data": step.data})
		told := ""
		if step.told != "" {
			told, _ = browser.waitFrame(t, "error", 5*time.Second)["message"].(string)
		}
		browser.send(t, ctx, map[string]any{"type": "ping"})
		browser.waitFrame(t, "pong", 5*time.Second)
		if typed := worker.typed(t); typed != step.typed || told != step.told {
			t.Errorf("%q: typed %q, told %q, want %q, %q", step.data, typed, told, step.typed, step.told)
		}
	}
	browser.send(t, ctx, map[string]any{"type": "input", "data": "ls; sudo id\n"})
	if held := browser.waitFrame(t, "approval_pending", 5*time.Second); held["command"] != "ls; sudo id\n" {
		t.Errorf("held %v", held)
	}
}

// Input held under a request id that is taken is dropped, and its browser goes
// on typing.
func TestBrowserInputHeldUnderATakenID(t *testing.T) {
	ts, worker := inputPolicyServer(t, fixedIDHoldGate{id: "taken"})
	ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: "taken", Status: hub.ApprovalPending, ExpiresAt: ts.srv.clock.Wall() + 60})
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	browser := gatedBrowser(t, ctx, ts)
	for range 2 {
		browser.send(t, ctx, map[string]any{"type": "input", "data": "ls\n"})
		if told := browser.waitFrame(t, "error", 5*time.Second)["message"]; told != "Approval request ID collision." {
			t.Errorf("told %v", told)
		}
	}
	if typed := worker.typed(t); typed != "" {
		t.Errorf("typed %q", typed)
	}
}
