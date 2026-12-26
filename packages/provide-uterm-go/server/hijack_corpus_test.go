//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"net/http"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// roleGate redacts for each role by its own rules, or fails.
type roleGate struct {
	rules map[string][]hub.RedactionRule
	err   error
}

func (g roleGate) GetRedactionRules(_ context.Context, pc hub.PolicyContext) ([]hub.RedactionRule, error) {
	return g.rules[*pc.Role], g.err
}

// policyServer is a test server whose hub redacts output by gate.
func policyServer(t *testing.T, gate hub.OutputPolicyGate) *testServer {
	t.Helper()
	return newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{
			Clock: deps.Clock, OutputPolicyGate: gate,
			OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
		})
	})
}

type snapshotRow struct {
	Name, Role string
	Policy     map[string][]hub.RedactionRule
	PromptID   string `json:"prompt_id"`
	Stored     map[string]any
	Snapshot   map[string]any
}

func (row snapshotRow) gate() hub.OutputPolicyGate {
	if row.Policy == nil {
		return nil
	}
	return roleGate{rules: row.Policy}
}

func snapshotRows(t *testing.T) []snapshotRow {
	t.Helper()
	var rows []snapshotRow
	decodeCorpus(t, "security_output", "hijack_snapshot", &rows)
	for _, row := range rows {
		delete(row.Snapshot, "event_seq") // the reference's own bookkeeping
	}
	return rows
}

// TestHijackSnapshotCorpus: holding the lease grants input, not a way around
// the output policy, and the prompt id is read from what is left.
func TestHijackSnapshotCorpus(t *testing.T) {
	for _, row := range snapshotRows(t) {
		ts := policyServer(t, row.gate())
		worker := ts.setupWorker(t, "w1")
		headers := as("admin1", row.Role)
		hijackID := acquireLease(t, ts, "w1", adminHeaders())
		committed := ts.hub.CommitSnapshot("w1", worker, row.Stored)
		rec := ts.do("GET", "/worker/w1/hijack/"+hijackID+"/snapshot?wait_ms=50", "", headers)
		answer := decode(t, rec.Body.Bytes())
		row.Snapshot["event_seq"] = float64(committed["event_seq"].(int)) // the lease is an event too
		if rec.Code != http.StatusOK || !reflect.DeepEqual(answer["snapshot"], any(row.Snapshot)) ||
			answer["prompt_id"] != row.PromptID {
			t.Errorf("%s: %d %s", row.Name, rec.Code, rec.Body.String())
		}
	}
}

// TestSessionSnapshotCorpus: the sessions API shows no more of a screen than
// the lease holder's own view of it.
func TestSessionSnapshotCorpus(t *testing.T) {
	for _, row := range snapshotRows(t) {
		ts := policyServer(t, row.gate())
		ts.reg.add("w1", "admin1", "public")
		worker := &fakeWorkerWS{}
		if _, err := ts.hub.RegisterWorker(context.Background(), "w1", worker); err != nil {
			t.Fatal(err)
		}
		row.Snapshot["event_seq"] = float64(ts.hub.CommitSnapshot("w1", worker, row.Stored)["event_seq"].(int))
		rec := ts.do("GET", "/api/sessions/w1/snapshot", "", as("reader", row.Role))
		answer := decode(t, rec.Body.Bytes())
		for _, freshness := range []string{"snapshot_age_ms", "snapshot_source", "snapshot_requested"} {
			delete(answer, freshness)
		}
		if rec.Code != http.StatusOK || !reflect.DeepEqual(answer, row.Snapshot) {
			t.Errorf("%s: %d %s", row.Name, rec.Code, rec.Body.String())
		}
	}
	ts := policyServer(t, roleGate{err: errors.New("webhook down")})
	ts.hub.CommitSnapshot("w1", ts.setupWorker(t, "w1"), map[string]any{"type": "snapshot", "screen": "SECRET"})
	rec := ts.do("GET", "/api/sessions/w1/snapshot", "", adminHeaders())
	if rec.Code != http.StatusServiceUnavailable || decode(t, rec.Body.Bytes())["detail"] != outputPolicyUnavailable {
		t.Errorf("policy down: %d %s", rec.Code, rec.Body.String())
	}
}

// A policy that cannot be asked withholds the screen.
func TestHijackSnapshotFailsClosed(t *testing.T) {
	ts := policyServer(t, roleGate{err: errors.New("webhook down")})
	worker := ts.setupWorker(t, "w1")
	hijackID := acquireLease(t, ts, "w1", adminHeaders())
	ts.hub.CommitSnapshot("w1", worker, map[string]any{"type": "snapshot", "screen": "SECRET"})
	rec := ts.do("GET", "/worker/w1/hijack/"+hijackID+"/snapshot?wait_ms=50", "", adminHeaders())
	if rec.Code != http.StatusServiceUnavailable || decode(t, rec.Body.Bytes())["detail"] != outputPolicyUnavailable {
		t.Errorf("%d %s", rec.Code, rec.Body.String())
	}
}

// TestHijackLeaseCorpus replays who may release a lease at the first moment
// anybody can know its id: while the change that announces it is going out.
func TestHijackLeaseCorpus(t *testing.T) {
	var rows []struct {
		Name         string
		AcquiredBy   *string `json:"acquired_by"`
		SessionOwner string  `json:"session_owner"`
		Tenant       *string
		HisTenant    *string `json:"requester_tenant"`
		Requester    string
		Admin        bool
		Status       int
	}
	decodeCorpus(t, "security_identity", "hijack_lease", &rows)
	for _, row := range rows {
		// Whoever is no admin may still hijack this one session, which is what
		// lets a stranger reach the release at all.
		signedIn := func(subject string, tenant *string) map[string]string {
			headers := as(subject, "admin")
			if tenant != nil {
				headers["X-Tenant"] = *tenant
			}
			return headers
		}
		sessionAdmin := func(subject string, tenant *string) map[string]string {
			headers := signedIn(subject, tenant)
			headers["X-Admin-Session-Scope"] = "w1"
			return headers
		}
		requester := sessionAdmin(row.Requester, row.HisTenant)
		if row.Admin {
			requester = signedIn(row.Requester, row.HisTenant)
		}
		status := 0
		var ts *testServer
		release := func(workerID string) {
			hijackID := ts.hub.Registry.Get(workerID).HijackSession.HijackID
			status = ts.do("POST", "/worker/w1/hijack/"+hijackID+"/release", "", requester).Code
		}
		ts = newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
			deps.Hub = hub.NewTermHub(hub.TermHubConfig{
				Clock: deps.Clock, OnMetric: deps.Metrics.Inc, Logger: deps.Logger,
				OnHijackChanged: func(workerID string, enabled bool, _ *string) error {
					if enabled {
						release(workerID)
					}
					return nil
				},
			})
		})
		ts.setupWorker(t, "w1")
		ts.reg.add("w1", row.SessionOwner, "public")
		ts.reg.inTenant("w1", row.Tenant)
		if row.AcquiredBy != nil {
			ts.do("POST", "/worker/w1/hijack/acquire", `{}`, sessionAdmin(*row.AcquiredBy, row.Tenant))
		} else {
			// Every caller of this port's route is signed in; only the hub's
			// own API can make a lease nobody owns.
			if ok, reason, err := ts.hub.TryAcquireRestHijack(
				context.Background(), "w1", "operator", 60, "a1", ts.srv.clock.Monotonic(), nil); !ok || err != nil {
				t.Fatal(reason, err)
			}
			release("w1")
		}
		if status != row.Status {
			t.Errorf("%s: %d, want %d", row.Name, status, row.Status)
		}
	}
}

// A lease is given each screen once, and at once: also one that the worker sent
// before the holder asked, whatever its clock says.
func TestHijackSnapshotIsTheNextOne(t *testing.T) {
	ts := newTestServer(t, nil)
	worker := ts.setupWorker(t, "w1")
	commit := func(screen string) {
		ts.hub.CommitSnapshot("w1", worker, map[string]any{"type": "snapshot", "screen": screen, "ts": 1.0})
	}
	next := func(hijackID string) any {
		t.Helper()
		rec := ts.do("GET", "/worker/w1/hijack/"+hijackID+"/snapshot?wait_ms=50", "", adminHeaders())
		if rec.Code != http.StatusOK {
			t.Fatalf("%d %s", rec.Code, rec.Body.String())
		}
		snapshot, _ := decode(t, rec.Body.Bytes())["snapshot"].(map[string]any)
		return snapshot["screen"]
	}
	commit("first")
	hijackID := acquireLease(t, ts, "w1", adminHeaders())
	got := []any{next(hijackID), next(hijackID)}
	commit("second")
	commit("third")
	got = append(got, next(hijackID), next(hijackID))
	if want := []any{"first", nil, "third", nil}; !reflect.DeepEqual(got, want) {
		t.Errorf("was given %v, want %v", got, want)
	}
}

// The event quotes 120 characters of the keys, not 120 bytes.
func TestHijackSendEventQuotesCharacters(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.setupWorker(t, "w1")
	hijackID := acquireLease(t, ts, "w1", adminHeaders())
	body := `{"keys":"` + strings.Repeat("é", 121) + `"}`
	if rec := ts.do("POST", "/worker/w1/hijack/"+hijackID+"/send", body, adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("%d %s", rec.Code, rec.Body.String())
	}
	events := ts.hub.GetRecentEvents(context.Background(), "w1", 1)
	data, _ := events[0]["data"].(map[string]any)
	if want := strings.Repeat("é", 120); data["keys"] != want {
		t.Errorf("event %v, want its keys to be %s", events[0], want)
	}
}
