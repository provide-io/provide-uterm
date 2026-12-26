//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// onlooker is somebody in a session, by the names of the corpus.
type onlooker struct {
	role      string
	principal *serverauth.Principal
}

func onlookers() map[string]onlooker {
	here := "w1"
	return map[string]onlooker{
		"admin": {"admin", &serverauth.Principal{SubjectID: "alice", Roles: serverauth.NewSet("admin")}},
		"session_admin": {"admin", &serverauth.Principal{
			SubjectID: "guest", Roles: serverauth.NewSet("admin"), AdminSessionScope: &here,
		}},
		"tenant_admin": {"admin", &serverauth.Principal{SubjectID: "boss", TenantID: new("acme"), Roles: serverauth.NewSet("admin")}},
		"outsider":     {"viewer", &serverauth.Principal{SubjectID: "boss", TenantID: new("globex"), Roles: serverauth.NewSet("admin")}},
		"operator":     {"operator", &serverauth.Principal{SubjectID: "carol", Roles: serverauth.NewSet("operator")}},
		"viewer":       {"viewer", &serverauth.Principal{SubjectID: "dave", Roles: serverauth.NewSet("viewer")}},
	}
}

// onlookingBrowser keeps what the browser of an onlooker is sent.
type onlookingBrowser struct {
	onlooker
	mu   sync.Mutex
	sent []string
}

func (b *onlookingBrowser) OnlyWatches() bool { return onlyWatches(b.onlooker) }

// onlyWatches is whether somebody is of another tenant than the sessions are.
func onlyWatches(person onlooker) bool {
	return person.principal.TenantID != nil && *person.principal.TenantID != "acme"
}

func (b *onlookingBrowser) serverPrincipal() *serverauth.Principal { return b.principal }

func (b *onlookingBrowser) SendText(_ context.Context, payload string) error {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.sent = append(b.sent, payload)
	return nil
}

// told is what the browser was shown in the terminal, and told about approvals.
func (b *onlookingBrowser) told(t *testing.T) (terminal string, frames []map[string]any) {
	t.Helper()
	b.mu.Lock()
	defer b.mu.Unlock()
	return decoded(t, strings.Join(b.sent, ""))
}

func decoded(t *testing.T, stream string) (terminal string, approvals []map[string]any) {
	t.Helper()
	chunks, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(stream)
	if err != nil {
		t.Fatal(err)
	}
	approvals = []map[string]any{}
	for _, chunk := range chunks {
		switch chunk := chunk.(type) {
		case controlchannel.DataChunk:
			terminal += chunk.Data
		case controlchannel.ControlChunk:
			if kind, _ := chunk.Control["type"].(string); strings.HasPrefix(kind, "approval_") {
				delete(chunk.Control, "ts")
				delete(chunk.Control, "expires_at")
				approvals = append(approvals, chunk.Control)
			}
		}
	}
	return terminal, approvals
}

func onlook(t *testing.T, h *hub.TermHub, workerID string) map[string]*onlookingBrowser {
	t.Helper()
	browsers := map[string]*onlookingBrowser{}
	for who, person := range onlookers() {
		browsers[who] = &onlookingBrowser{onlooker: person}
		if _, err := h.RegisterBrowser(context.Background(), workerID, browsers[who], person.role, false); err != nil {
			t.Fatal(err)
		}
	}
	return browsers
}

// TestFanoutOutcomesCorpus replays security_identity § fanout_outcomes: each
// session that a held fan-out would type in has what became of it in its events,
// and those there who can decide are told of the wait and of the outcome.
func TestFanoutOutcomesCorpus(t *testing.T) {
	var rows []struct {
		Command, Decision string
		Now               struct {
			Action string
			Reason *string
		}
		Approvals map[string]map[string][]map[string]any
	}
	decodeCorpus(t, "security_identity", "fanout_outcomes", &rows)
	ctx := context.Background()
	for _, row := range rows {
		policy := newPolicyEndpoint(t, `{"action":"hold"}`)
		clock := hub.NewManualClock(float64(time.Now().Unix()))
		govern := governedBy(policy, nil)
		ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Clock = clock
			govern(cfg, deps)
		})
		members := make([]string, 0, len(row.Approvals))
		browsers := map[string]map[string]*onlookingBrowser{}
		for workerID := range row.Approvals {
			members = append(members, workerID)
			if _, err := ts.hub.RegisterWorker(ctx, workerID, &fakeWorkerWS{}); err != nil {
				t.Fatal(err)
			}
			browsers[workerID] = onlook(t, ts.hub, workerID)
			if workerID != "secret" { // which alice may not read
				ts.reg.add(workerID, "alice", "public")
				ts.reg.inTenant(workerID, new("acme"))
			}
		}
		group := &fanout.Group{GroupID: "g1", Name: "g", WorkerIDs: members, CreatedBy: "/alice"}
		if _, err := ts.srv.fanout.CreateGroup(group, "/alice"); err != nil {
			t.Fatal(err)
		}
		held, err := ts.srv.fanout.Send(ctx, "g1", row.Command, onlookers()["admin"].principal, new(1), new(200))
		if err != nil || held.ApprovalID == "" {
			t.Fatalf("%+v, %v", held, err)
		}
		if row.Now.Reason == nil {
			policy.say(`{"action":"` + row.Now.Action + `"}`)
		} else {
			policy.say(`{"action":"` + row.Now.Action + `","reason":"` + *row.Now.Reason + `"}`)
		}
		if row.Decision == "expire" {
			clock.SetWall(clock.Wall() + 301)
			ts.hub.Approvals.CleanupExpired()
		} else {
			ts.do("POST", "/api/approvals/"+held.ApprovalID+"/"+row.Decision, "", as("bob", "admin"))
		}
		name := row.Decision + "/" + row.Now.Action
		for workerID, want := range row.Approvals {
			got := map[string][]map[string]any{"events": {}}
			for _, event := range ts.hub.GetRecentEvents(ctx, workerID, 10) {
				if event["type"] == "approval_resolved" {
					got["events"] = append(got["events"], map[string]any{"type": event["type"], "data": event["data"]})
				}
			}
			for who, browser := range browsers[workerID] {
				_, got[who] = browser.told(t)
			}
			for who, shown := range got {
				for _, frame := range shown {
					if data, ok := frame["data"].(map[string]any); ok {
						frame = data
					}
					if frame["request_id"] != held.ApprovalID {
						t.Errorf("%s: %s in %s is told of %v", name, who, workerID, frame)
					}
					frame["request_id"] = "<id>"
				}
			}
			if !reflect.DeepEqual(got, want) {
				t.Errorf("%s in %s:\n got %v\nwant %v", name, workerID, got, want)
			}
		}
	}
}

// TestApprovalsShownCorpus replays security_identity § approvals_shown: who reads
// a held command whole, and what an admin who connects later is shown.
func TestApprovalsShownCorpus(t *testing.T) {
	var corpus struct {
		Tenants map[string]*string
		Held    []struct {
			ID, Status string
			WorkerID   string   `json:"worker_id"`
			WorkerIDs  []string `json:"worker_ids"`
		}
		Later []struct {
			Who   string
			Shown []map[string]any
		}
		Typed struct {
			Command, Reason string
			Cases           []struct {
				Who, Terminal string
				Shown         []string
			}
		}
	}
	decodeCorpus(t, "security_identity", "approvals_shown", &corpus)
	ctx := context.Background()

	ts := newTestServer(t, nil)
	for workerID, tenant := range corpus.Tenants {
		ts.reg.add(workerID, "alice", "public")
		ts.reg.inTenant(workerID, tenant)
	}
	for _, held := range corpus.Held {
		ts.hub.Approvals.Add(&hub.ApprovalRequest{
			ID: held.ID, WorkerID: held.WorkerID, WorkerIDs: held.WorkerIDs, IsFanout: len(held.WorkerIDs) != 0,
			SubmitterID: "bob", Command: "echo " + held.ID + "\n", Status: hub.ApprovalStatus(held.Status),
			ExpiresAt: ts.srv.clock.Wall() + 60,
		})
	}
	for _, row := range corpus.Later {
		if _, shown := decoded(t, connectedTo(t, ts, "w1", onlookers()[row.Who])); !reflect.DeepEqual(shown, row.Shown) {
			t.Errorf("%s is shown %v, want %v", row.Who, shown, row.Shown)
		}
	}

	typed := corpus.Typed
	ts = newTestServer(t, nil)
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", corpus.Tenants["w1"])
	browsers := onlook(t, ts.hub, "w1")
	typist := &silentApprovalBrowser{}
	if _, err := ts.hub.RegisterBrowser(ctx, "w1", typist, "admin", false); err != nil {
		t.Fatal(err)
	}
	if ok, reason := ts.hub.TryAcquireWsHijack(ctx, "w1", typist); !ok {
		t.Fatal(reason)
	}
	id, err := ts.hub.ParkBrowserForApproval(ctx, "w1", typist, typed.Command, hub.PolicyDecision{Action: "hold", TimeoutS: 60})
	if err != nil {
		t.Fatal(err)
	}
	if resolved, err := ts.hub.ResolveApproval(ctx, id, false, &typed.Reason, nil); !resolved || err != nil {
		t.Fatal(resolved, err)
	}
	for _, row := range typed.Cases {
		terminal, frames := browsers[row.Who].told(t)
		shown := []string{}
		for _, frame := range frames {
			if command, ok := frame["command"].(string); ok {
				shown = append(shown, command)
			}
		}
		if terminal != row.Terminal || !reflect.DeepEqual(shown, row.Shown) {
			t.Errorf("%s: shown %q and %q, want %q and %q", row.Who, shown, terminal, row.Shown, row.Terminal)
		}
	}
}

// connectedTo is all that the browser of an onlooker is sent when it connects.
func connectedTo(t *testing.T, ts *testServer, workerID string, person onlooker) string {
	t.Helper()
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		browser := &browserConn{wsBase: wsBase{conn: conn}, principal: person.principal, onlyWatches: onlyWatches(person)}
		state, err := ts.hub.RegisterBrowser(r.Context(), workerID, browser, person.role, true)
		if err != nil || !ts.srv.browserHandshake(r.Context(), workerID, browser, person.role, false, state) {
			t.Error("the handshake failed", err)
		}
		_ = conn.Close(websocket.StatusNormalClosure, "")
	}))
	defer endpoint.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	conn, _, err := websocket.Dial(ctx, endpoint.URL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = conn.CloseNow() }()
	var stream strings.Builder
	for {
		_, payload, err := conn.Read(ctx)
		if err != nil {
			return stream.String()
		}
		stream.Write(payload)
	}
}
