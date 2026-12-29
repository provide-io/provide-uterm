//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package fanout

import (
	"context"
	"encoding/json"
	"os"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// answers is a policy that gives one decision, and remembers what it was asked.
type answers struct {
	decision hub.PolicyDecision
	command  string
	asked    hub.PolicyContext
	groupID  string
}

func (a *answers) InterceptFanout(_ context.Context, command string, pc hub.PolicyContext, groupID string) hub.PolicyDecision {
	a.command, a.asked, a.groupID = command, pc, groupID
	return a.decision
}

type governed struct {
	*Controller
	policy     *answers
	hub        *fakeHub
	authorizer *fakeAuthorizer
	approvals  *hub.InMemoryApprovalStore
	clock      *hub.ManualClock
}

// newGoverned is a controller whose policy holds everything, and whose group g1
// has the members, all of whose workers are connected.
func newGoverned(t *testing.T, members ...string) *governed {
	t.Helper()
	clock := hub.NewManualClock(1000)
	g := &governed{
		policy:     &answers{decision: hub.PolicyDecision{Action: "hold"}},
		hub:        newFakeHub(nil, members...),
		authorizer: allowAllAuthorizer(),
		approvals:  hub.NewInMemoryApprovalStore(clock),
		clock:      clock,
	}
	g.Controller = NewController(g.hub, Config{
		Clock: clock, Authorizer: g.authorizer, Policy: g.policy, Approvals: g.approvals,
	})
	if _, err := g.CreateGroup(newGroup(t, members, nil), "/alice"); err != nil {
		t.Fatal(err)
	}
	return g
}

func (g *governed) send(t *testing.T) Result {
	t.Helper()
	return mustSend(t, g.Controller, "g1", "ls\n", "alice", 1, 200)
}

func (g *governed) typed() string {
	g.hub.mu.Lock()
	defer g.hub.mu.Unlock()
	typed := ""
	for _, call := range g.hub.sends {
		text, _ := call.Msg["data"].(string)
		typed += text
	}
	return typed
}

// TestFanoutReleaseCorpus: an approved command is put to the policy again, and
// only a deny stops it (security_identity § fanout_release).
func TestFanoutReleaseCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_identity_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Rows []struct {
			Command   string
			Now       struct{ Action, Reason *string }
			Delivered bool
			Detail    *string
			Typed     string
		} `json:"fanout_release"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Rows) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Rows), err)
	}
	for _, row := range corpus.Rows {
		g := newGoverned(t, "w1")
		held := mustSend(t, g.Controller, "g1", row.Command, "alice", 1, 200)
		if held.ApprovalID == "" || held.SendID != held.ApprovalID || held.Error != "" || g.typed() != "" {
			t.Fatalf("held = %+v, typed %q", held, g.typed())
		}
		g.policy.decision = hub.PolicyDecision{Action: *row.Now.Action, Reason: row.Now.Reason}
		got := g.Resolve(context.Background(), g.approvals.Get(held.ApprovalID), true)
		detail := ""
		if row.Detail != nil {
			detail = *row.Detail
		}
		if !got.Resolved || got.Delivered != row.Delivered || got.Detail != detail || g.typed() != row.Typed {
			t.Errorf("%s: %+v, typed %q", *row.Now.Action, got, g.typed())
		}
		status := hub.ApprovalRefused
		if row.Delivered {
			status = hub.ApprovalApproved
		}
		if now := g.approvals.Get(held.ApprovalID).Status; now != status {
			t.Errorf("%s: the request is %s, want %s", *row.Now.Action, now, status)
		}
	}
}

type noWorker struct{}

func (noWorker) SendText(context.Context, string) error { return nil }

// TestFanoutHoldCorpus: a held command is announced in the events of the sessions
// it would be typed in (security_identity § fanout_hold), which is where somebody
// who decides about them reads.
func TestFanoutHoldCorpus(t *testing.T) {
	raw, err := os.ReadFile("../../provide-uterm-ts/testdata/security_identity_golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var corpus struct {
		Hold []struct {
			Principal  string                      `json:"principal"`
			GroupID    string                      `json:"group_id"`
			Command    string                      `json:"command"`
			Unreadable []string                    `json:"unreadable"`
			Events     map[string][]map[string]any `json:"events"`
		} `json:"fanout_hold"`
	}
	if err := json.Unmarshal(raw, &corpus); err != nil || len(corpus.Hold) == 0 {
		t.Fatalf("%d rows, %v", len(corpus.Hold), err)
	}
	for _, row := range corpus.Hold {
		g := newGoverned(t)
		termHub := hub.NewTermHub(hub.TermHubConfig{Clock: g.clock})
		g.Controller.hub = termHub
		members := make([]string, 0, len(row.Events))
		for workerID := range row.Events {
			members = append(members, workerID)
			if _, err := termHub.RegisterWorker(context.Background(), workerID, noWorker{}); err != nil {
				t.Fatal(err)
			}
		}
		group := newGroup(t, members, func(group *Group) { group.GroupID, group.CreatedBy = row.GroupID, "/"+row.Principal })
		if _, err := g.CreateGroup(group, "/"+row.Principal); err != nil {
			t.Fatal(err)
		}
		g.authorizer.denied = map[string]bool{}
		for _, workerID := range row.Unreadable {
			g.authorizer.denied[workerID] = true
		}
		held := mustSend(t, g.Controller, row.GroupID, row.Command, row.Principal, 1, 200)
		for workerID, want := range row.Events {
			got := []map[string]any{}
			for _, event := range termHub.GetRecentEvents(context.Background(), workerID, 10) {
				if event["type"] != "terminal.fanout.hold" {
					continue
				}
				data, _ := event["data"].(map[string]any)
				if data["request_id"] != held.ApprovalID {
					t.Errorf("%s: the event names the request %v, not %s", workerID, data["request_id"], held.ApprovalID)
				}
				delete(data, "request_id")
				got = append(got, map[string]any{"type": event["type"], "data": data})
			}
			if !reflect.DeepEqual(got, want) {
				t.Errorf("%s:\n got %v\nwant %v", workerID, got, want)
			}
		}
	}
}

func TestPolicyIsToldWhoSendsWhat(t *testing.T) {
	g := newGoverned(t, "w1", "w2")
	g.hub.tenants = map[string]string{"w1": "acme"}
	held := g.send(t)
	role, action := "admin", "fanout_send"
	want := hub.PolicyContext{
		WorkerID: "group:g1", ClientID: "alice", Role: &role, Action: &action,
		Metadata: map[string]any{"is_fanout": true, "group_id": "g1", "session_tenant_ids": map[string]any{"w1": "acme", "w2": nil}},
	}
	if g.policy.command != "ls\n" || g.policy.groupID != "g1" || !reflect.DeepEqual(g.policy.asked, want) {
		t.Errorf("asked %q for %s: %+v", g.policy.command, g.policy.groupID, g.policy.asked)
	}
	request := g.approvals.Get(held.ApprovalID)
	if request.WorkerID != "group:g1" || request.SubmitterID != "alice" || request.Command != "ls\n" ||
		*request.GroupID != "g1" || !request.IsFanout || request.CreatedAt != 1000 || request.ExpiresAt != 1300 {
		t.Errorf("request = %+v", request)
	}
	for role, roles := range map[string][]string{
		"admin": {"viewer", "admin", "operator"}, "operator": {"operator", "viewer"}, "viewer": nil,
	} {
		if got := strongestRole(&serverauth.Principal{Roles: serverauth.NewSet(roles...)}); got != role {
			t.Errorf("%v is %s, want %s", roles, got, role)
		}
	}
}

func TestPolicyDenies(t *testing.T) {
	frozen, empty := "frozen", ""
	for want, decision := range map[string]hub.PolicyDecision{
		"frozen":        {Action: "deny", Reason: &frozen},
		blockedByPolicy: {Action: "deny", Reason: &empty},
	} {
		g := newGoverned(t, "w1")
		g.policy.decision = decision
		got := g.send(t)
		if got.Error != want || got.ApprovalID != "" || len(got.Results) != 0 || g.typed() != "" {
			t.Errorf("%+v, typed %q", got, g.typed())
		}
	}
	// An answer that is none of the three is no permission, before or after.
	g := newGoverned(t, "w1")
	held := g.send(t)
	g.policy.decision = hub.PolicyDecision{}
	if got := g.send(t); got.Error != blockedByPolicy {
		t.Errorf("%+v", got)
	}
	if got := g.Resolve(context.Background(), g.approvals.Get(held.ApprovalID), true); got.Delivered || g.typed() != "" {
		t.Errorf("%+v, typed %q", got, g.typed())
	}
}

func TestACommandThatCannotBeKeptIsRefused(t *testing.T) {
	g := newGoverned(t, "w1")
	g.newID = func() string { return "taken" }
	if got := g.send(t); got.ApprovalID != "taken" {
		t.Fatalf("%+v", got)
	}
	if got := g.send(t); got.Error != noApprovalStore || got.ApprovalID != "" {
		t.Errorf("an id that is taken: %+v", got)
	}
	g.approvals = nil
	g.Controller.approvals = nil
	if got := g.send(t); got.Error != noApprovalStore {
		t.Errorf("no store: %+v", got)
	}
}

func TestAHeldCommandIsDecidedOnce(t *testing.T) {
	ctx := context.Background()
	g := newGoverned(t, "w1")
	request := g.approvals.Get(g.send(t).ApprovalID)
	if got := g.Resolve(ctx, request, false); !got.Resolved || !got.Delivered || got.Detail != "" {
		t.Errorf("reject: %+v", got)
	}
	if status := g.approvals.Get(request.ID).Status; status != hub.ApprovalRejected {
		t.Errorf("rejected request is %s", status)
	}
	if got := g.Resolve(ctx, request, true); got.Resolved {
		t.Errorf("approved after the rejection: %+v", got)
	}
	late := g.approvals.Get(g.send(t).ApprovalID)
	g.clock.SetWall(1300)
	if got := g.Resolve(ctx, late, true); got.Resolved {
		t.Errorf("approved too late: %+v", got)
	}
	// A request that the controller did not make holds nothing to send.
	if got := g.Resolve(ctx, &hub.ApprovalRequest{ID: "x"}, true); got.Resolved {
		t.Errorf("a stranger's request: %+v", got)
	}
	if g.typed() != "" {
		t.Errorf("typed %q", g.typed())
	}
}

// Between the holding and the approval, whoever sent it may have lost the right
// to, and the members may have gone.
func TestAnApprovedCommandIsAuthorizedAgain(t *testing.T) {
	for _, row := range []struct {
		name      string
		change    func(g *governed)
		delivered bool
		detail    string
	}{
		{"no admin any more", func(g *governed) { g.authorizer.admin = false }, false, "fanout_error:" + ErrAdminRequired.Error()},
		{"no group any more", func(g *governed) { g.DeleteGroup("g1", "/alice") }, false, "fanout_error:fan-out group not found"},
		{"one member lost", func(g *governed) { g.authorizer.denied = map[string]bool{"w2": true} }, true, "fanout_partial_failure:w2"},
		{"every member lost", func(g *governed) {
			g.authorizer.denied = map[string]bool{"w1": true, "w2": true}
		}, false, "fanout_delivery_failed:w1,w2"},
	} {
		g := newGoverned(t, "w1", "w2")
		request := g.approvals.Get(g.send(t).ApprovalID)
		row.change(g)
		got := g.Resolve(context.Background(), request, true)
		if !got.Resolved || got.Delivered != row.delivered || got.Explained() != row.detail {
			t.Errorf("%s: %+v", row.name, got)
		}
	}
	g := newGoverned(t)
	got := g.Resolve(context.Background(), g.approvals.Get(g.send(t).ApprovalID), true)
	if got.Delivered || got.Detail != "fanout_no_targets" {
		t.Errorf("an empty group: %+v", got)
	}
}

func TestResultMapSaysWhatHappened(t *testing.T) {
	plain := Result{}.Map()
	if plain["error"] != nil || plain["approval_id"] != nil || plain["approval_required"] != false {
		t.Errorf("%v", plain)
	}
	held := Result{ApprovalID: "a"}.Map()
	if held["approval_id"] != "a" || held["approval_required"] != true {
		t.Errorf("%v", held)
	}
	if refused := (Result{Error: "no"}).Map(); refused["error"] != "no" {
		t.Errorf("%v", refused)
	}
}
