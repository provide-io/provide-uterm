//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"io"
	"maps"
	"math"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// tellingRegistry keeps the changes of its sessions, and says that there are some.
type tellingRegistry struct {
	*fakeRegistry
	hub *hub.TermHub
}

func (r tellingRegistry) CreateSession(ctx context.Context, payload map[string]any) (*SessionStatus, error) {
	status, err := r.fakeRegistry.CreateSession(ctx, payload)
	r.add(status.SessionID, stringField(payload, "owner"), stringField(payload, "visibility"))
	if tenant, has := payload["tenant_id"].(string); has {
		r.inTenant(status.SessionID, &tenant)
	}
	r.hub.Registry.SessionCreated(status.SessionID)
	return status, err
}

func (r tellingRegistry) UpdateSession(ctx context.Context, id string, payload map[string]any) (*SessionStatus, error) {
	r.mu.Lock()
	changed := *r.defs[id]
	if owner, moved := payload["owner"].(string); moved {
		changed.Owner = &owner
	}
	if visibility, shown := payload["visibility"].(string); shown {
		changed.Visibility = visibility
	}
	r.defs[id] = &changed
	r.mu.Unlock()
	r.hub.Registry.SessionChanged(id)
	return r.fakeRegistry.UpdateSession(ctx, id, payload)
}

func (r tellingRegistry) DeleteSession(ctx context.Context, id string) error {
	defer r.hub.Registry.EndSession(id)
	return r.fakeRegistry.DeleteSession(ctx, id)
}

// kept is something that stays open.
type kept struct {
	visit   *withdrawal.Visit
	socket  *closeWatcher
	answers chan map[string]any // of a request
}

// ended is what the other end was told, once it was.
func (k *kept) ended(t *testing.T) map[string]any {
	switch {
	case k.socket != nil:
		end := k.socket.waitClose(t)
		return map[string]any{"code": float64(end.Code), "reason": end.Reason}
	case k.answers != nil:
		select {
		case answer := <-k.answers:
			return answer
		case <-time.After(5 * time.Second):
			t.Fatal("the request was not answered")
		}
	}
	waitUntil(t, 5*time.Second, func() bool { return isOver(k.visit) })
	return map[string]any{}
}

func isOver(visit *withdrawal.Visit) bool {
	select {
	case <-visit.Over():
		return true
	default:
		return false
	}
}

type wireStep struct {
	What   string
	Person json.RawMessage
	Link   *string
	Method string
	Path   string
	Body   json.RawMessage
	Status int
	Keep   string
	Role   string
	Ended  map[string]map[string]any
	Worker []string
}

// wire is a server and what is open there.
type wire struct {
	ts     *testServer
	base   string
	key    map[string]any
	open   map[string]*kept
	worker *fakeWorkerWS
	told   int
}

func newWire(t *testing.T) *wire {
	t.Helper()
	var sessions []struct {
		SessionID  string `json:"session_id"`
		TenantID   string `json:"tenant_id"`
		Visibility string
		Owner      string
	}
	decodeCorpus(t, "withdrawn", "wire", &sessions)
	var registry tellingRegistry
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.Auth.Mode, cfg.Auth.HeaderModeAcknowledged = "header", true
		deps.Auth = serverauth.NewLocalIdentityProvider(&cfg.Auth, deps.APIKeys, nil)
		registry = tellingRegistry{fakeRegistry: deps.Registry.(*fakeRegistry), hub: deps.Hub}
		deps.Registry = registry
	})
	w := &wire{ts: ts, open: map[string]*kept{}, worker: ts.setupWorker(t, "s1")}
	for _, one := range sessions {
		ts.reg.add(one.SessionID, one.Owner, one.Visibility)
		ts.reg.inTenant(one.SessionID, &one.TenantID)
	}
	ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{
		TunnelType: "terminal", ShareTokenHash: tunnel.HashToken("watch"), ControlTokenHash: tunnel.HashToken("drive"),
		ExpiresAt: farFuture,
	})
	base, stop := wsServer(t, ts)
	t.Cleanup(stop)
	w.base = base
	return w
}

func (w *wire) headers(person json.RawMessage, link *string) http.Header {
	headers := http.Header{}
	var who struct{ Subject, Role, Tenant string }
	if json.Unmarshal(person, &who) != nil {
		headers.Set("X-Api-Key", w.key["key"].(string))
	} else {
		headers.Set("X-Uterm-Principal", who.Subject)
		headers.Set("X-Uterm-Role", who.Role)
		if who.Tenant != "" {
			headers.Set("X-Uterm-Tenant", who.Tenant)
		}
	}
	if link != nil {
		headers.Set("Cookie", "uterm_tunnel_s1="+*link)
	}
	return headers
}

// ask is the answer to one request.
func (w *wire) ask(ctx context.Context, method, path, body string, headers http.Header) (int, string) {
	req, _ := http.NewRequestWithContext(ctx, method, "http"+strings.TrimPrefix(w.base, "ws")+path, strings.NewReader(body))
	req.Header = headers
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return 0, err.Error()
	}
	defer func() { _ = resp.Body.Close() }()
	said, _ := io.ReadAll(resp.Body)
	return resp.StatusCode, string(said)
}

// come opens what stays open.
func (w *wire) come(t *testing.T, ctx context.Context, step wireStep) *kept {
	before, headers, one := w.ts.srv.visits.All(), w.headers(step.Person, step.Link), &kept{}
	switch {
	case strings.HasPrefix(step.Path, "/ws/"):
		one.socket = dialWatcher(t, ctx, w.base+step.Path, headers)
		if role := one.socket.waitFrame(t, "hello")["role"]; role != step.Role {
			t.Errorf("%s: as %v", step.What, role)
		}
	case step.Method == "":
		one.answers = make(chan map[string]any, 1)
		go func() {
			status, said := w.ask(ctx, "GET", step.Path, "", headers)
			answer := map[string]any{"status": float64(status)}
			if parts := strings.Split(strings.TrimSpace(said), "\n\n"); status == http.StatusOK {
				var event map[string]any
				_ = json.Unmarshal([]byte(strings.TrimPrefix(parts[len(parts)-1], "data: ")), &event)
				answer["event"] = event
			} else {
				var detail struct{ Detail string }
				_ = json.Unmarshal([]byte(said), &detail)
				answer["detail"] = detail.Detail
			}
			one.answers <- answer
		}()
	default:
		if status, said := w.ask(ctx, step.Method, step.Path, `{"owner":"x"}`, headers); status != step.Status {
			t.Fatalf("%s: %d %s", step.What, status, said)
		}
	}
	waitUntil(t, 5*time.Second, func() bool {
		for _, visit := range w.ts.srv.visits.All() {
			if visit.Held() != nil && !contains(before, visit) {
				one.visit = visit
			}
		}
		return one.visit != nil
	})
	return one
}

func contains(visits []*withdrawal.Visit, one *withdrawal.Visit) bool {
	for _, visit := range visits {
		if visit == one {
			return true
		}
	}
	return false
}

// TestWithdrawnWireCorpus replays what ends at a server whose sessions, links and keys
// change, and what everybody there is told.
func TestWithdrawnWireCorpus(t *testing.T) {
	var scenarios []struct {
		Name  string
		Steps []wireStep
	}
	decodeCorpus(t, "withdrawn", "scenarios", &scenarios)
	if len(scenarios) < 6 {
		t.Fatalf("%d scenarios", len(scenarios))
	}
	for _, scenario := range scenarios {
		t.Run(scenario.Name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
			defer cancel()
			w := newWire(t)
			for _, step := range scenario.Steps {
				if step.Keep != "" {
					w.open[step.Keep] = w.come(t, ctx, step)
				} else {
					keyID, _ := w.key["key_id"].(string)
					status, said := w.ask(ctx, step.Method, strings.ReplaceAll(step.Path, "{key_id}", keyID),
						string(step.Body), w.headers(step.Person, step.Link))
					if status != step.Status {
						t.Fatalf("%s: %d %s", step.What, status, said)
					}
					if strings.HasSuffix(step.Path, "/api/keys") {
						_ = json.Unmarshal([]byte(said), &w.key)
					}
				}
				w.check(t, step)
			}
		})
	}
}

// check holds what has ended since the last step to what is to end by this one.
func (w *wire) check(t *testing.T, step wireStep) {
	t.Helper()
	ended := map[string]map[string]any{}
	for name, one := range maps.Clone(w.open) {
		if w.ts.srv.visits.Settle(one.visit); one.visit.End() != nil {
			ended[name] = one.ended(t)
			delete(w.open, name)
		}
	}
	if !reflect.DeepEqual(ended, step.Ended) {
		t.Errorf("%s:\n %v ended, want\n %v", step.What, ended, step.Ended)
	}
	var told []string
	for _, frame := range w.worker.got("control") {
		told = append(told, frame["action"].(string))
	}
	if now := told[w.told:]; strings.Join(now, " ") != strings.Join(step.Worker, " ") {
		t.Errorf("%s: the worker is told %v, want %v", step.What, now, step.Worker)
	}
	w.told = len(told)
}

// agentOf is a server with a tunnel s1, whose agent came with that.
func agentOf(t *testing.T, cameWith string) (*testServer, *closeWatcher) {
	t.Helper()
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.Tunnel.IPBinding = true
		deps.Clock = fixedClock{Clock: deps.Clock, wall: 1_800_000_000}
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, WorkerToken: new("every"), Logger: deps.Logger})
	})
	ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{WorkerTokenHash: tunnel.HashToken("run"), ExpiresAt: farFuture})
	base, stop := wsServer(t, ts)
	t.Cleanup(stop)
	token := map[string]string{"tunnel": "run", "every worker": "every"}[cameWith]
	agent := dialWatcher(t, t.Context(), base+"/tunnel/s1", http.Header{"Authorization": {"Bearer " + token}})
	waitUntil(t, 5*time.Second, func() bool { return ts.hub.Registry.Get("s1") != nil })
	return ts, agent
}

// TestWithdrawnAgentCorpus replays which agents of a tunnel are let in after its tokens
// changed, and whether the one that is there stays.
func TestWithdrawnAgentCorpus(t *testing.T) {
	var rows []struct {
		CameWith string `json:"came_with"`
		Change   string
		Tokens   *struct {
			Worker     string
			ExpiresInS *float64 `json:"expires_in_s"`
			IssuedTo   *string  `json:"issued_to"`
		}
		LetIn bool `json:"let_in"`
		As    *string
	}
	decodeCorpus(t, "withdrawn", "agents", &rows)
	if len(rows) < 16 {
		t.Fatalf("%d rows", len(rows))
	}
	for _, row := range rows {
		ts, agent := agentOf(t, row.CameWith)
		ts.srv.deps.TunnelStore.DeleteToken("s1")
		if row.Tokens != nil {
			ends := math.Inf(1)
			if row.Tokens.ExpiresInS != nil {
				// The clock of the reference goes on until they come again.
				ends = ts.srv.clock.Wall() + *row.Tokens.ExpiresInS - 0.001
			}
			ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{
				WorkerTokenHash: tunnel.HashToken(row.Tokens.Worker), ExpiresAt: ends, IssuedIP: row.Tokens.IssuedTo,
			})
		}
		again := httptest.NewRequest("GET", "/tunnel/s1", http.NoBody)
		again.RemoteAddr = "192.0.2.7:4"
		again.Header.Set("Authorization", "Bearer "+map[string]string{"tunnel": "run", "every worker": "every"}[row.CameWith])
		if _, in := ts.srv.tunnelWorkerAuthorized(again, "s1"); in != row.LetIn {
			t.Errorf("%s, %s: let in is %t", row.CameWith, row.Change, in)
		}
		ts.srv.visits.SessionChanged("s1")
		if row.As != nil {
			if end := agent.waitClose(t); int(end.Code) != withdrawal.TunnelEnded.Code || end.Reason != withdrawal.TunnelEnded.Reason {
				t.Errorf("%s, %s: %d %s", row.CameWith, row.Change, end.Code, end.Reason)
			}
			continue
		}
		for _, visit := range ts.srv.visits.Of("s1") {
			if ts.srv.visits.Settle(visit); visit.End() != nil {
				t.Errorf("%s, %s: ended", row.CameWith, row.Change)
			}
		}
		_ = agent.conn.CloseNow()
	}
}

// TestForgottenTokensCorpus replays when the tokens of a tunnel are swept.
func TestForgottenTokensCorpus(t *testing.T) {
	var rows []struct {
		ExpiresInS *float64 `json:"expires_in_s"`
		Agent      *string
		Forgotten  bool
	}
	decodeCorpus(t, "withdrawn", "forgotten", &rows)
	if len(rows) < 15 {
		t.Fatalf("%d rows", len(rows))
	}
	for i, row := range rows {
		cameWith := "every worker"
		if row.Agent != nil {
			cameWith = *row.Agent
		}
		ts, agent := agentOf(t, cameWith)
		if row.Agent == nil {
			_ = agent.conn.CloseNow()
			waitUntil(t, 5*time.Second, func() bool { return len(ts.srv.visits.Of("s1")) == 0 })
		}
		ends := math.Inf(1)
		if row.ExpiresInS != nil {
			ends = ts.srv.clock.Wall() + *row.ExpiresInS
		}
		tokens, _ := ts.srv.deps.TunnelStore.GetToken("s1")
		tokens.ExpiresAt = ends
		ts.srv.deps.TunnelStore.PutToken("s1", tokens)
		ts.srv.sweepTunnels(t.Context())
		if _, left := ts.srv.deps.TunnelStore.GetToken("s1"); left == row.Forgotten {
			t.Errorf("row %d: left is %t", i, left)
		}
		_ = agent.conn.CloseNow()
	}
}

// fixedClock stands still.
type fixedClock struct {
	hub.Clock
	wall float64
}

func (c fixedClock) Wall() float64 { return c.wall }
