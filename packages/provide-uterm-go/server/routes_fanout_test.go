//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"encoding/json"
	"fmt"
	"log/slog"
	"net/http"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// decodeBody unmarshals a recorder body into a generic value.
func decodeBody(t *testing.T, body string) any {
	t.Helper()
	var v any
	if err := json.Unmarshal([]byte(body), &v); err != nil {
		t.Fatalf("decode body %q: %v", body, err)
	}
	return v
}

func permissiveFanoutTestServer(t *testing.T) *testServer {
	t.Helper()
	return newTestServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) {
		cfg.FanoutAllowUnknownMembers = true
	})
}

// TestAuditCommandsCorpus replays fanout_routes_golden.json: the audit log quotes
// the beginning of a command, and none of it that a cut has made unrecognizable
// as a secret.
func TestAuditCommandsCorpus(t *testing.T) {
	var rows []struct{ Data, Command string }
	decodeCorpus(t, "fanout_routes", "audit_commands", &rows)
	var log bytes.Buffer
	ts := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		cfg.FanoutAllowUnknownMembers = true
		deps.Audit = audit.NewTrail(slog.New(slog.NewJSONHandler(&log, nil)))
	})
	created := decodeBody(t, ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1"]}`, adminHeaders()).Body.String())
	path := "/api/fanout/groups/" + created.(map[string]any)["group_id"].(string) + "/send"
	for _, row := range rows {
		log.Reset()
		body, _ := json.Marshal(map[string]any{"data": row.Data, "quiesce_ms": 1, "max_response_ms": 1})
		if rec := ts.do("POST", path, string(body), adminHeaders()); rec.Code != 200 {
			t.Fatalf("send: %d %s", rec.Code, rec.Body)
		}
		var line struct{ Detail struct{ Command string } }
		if err := json.Unmarshal(log.Bytes(), &line); err != nil || line.Detail.Command != row.Command {
			t.Errorf("%q is recorded as %q, want %q (%v)", row.Data, line.Detail.Command, row.Command, err)
		}
	}
}

func TestFanoutCreateListSendDelete(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	adm := adminHeaders()

	// Create a group with two (unconnected) worker ids.
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"test-group","worker_ids":["w1","w2"],"mode":"parallel","divergence_threshold":0.75,"quiesce_ms":20,"max_response_ms":50,"stop_on_first_error":true}`, adm)
	if rec.Code != 200 {
		t.Fatalf("create status = %d, body=%s", rec.Code, rec.Body.String())
	}
	created := decodeBody(t, rec.Body.String()).(map[string]any)
	if created["name"] != "test-group" || created["session_count"].(float64) != 2 {
		t.Fatalf("create body = %+v", created)
	}
	groupID := created["group_id"].(string)

	// List includes the new group.
	rec = ts.do("GET", "/api/fanout/groups", "", adm)
	if rec.Code != 200 {
		t.Fatalf("list status = %d", rec.Code)
	}
	list := decodeBody(t, rec.Body.String()).([]any)
	found := false
	for _, g := range list {
		if g.(map[string]any)["group_id"] == groupID {
			found = true
		}
	}
	if !found {
		t.Fatalf("group %s not in list %+v", groupID, list)
	}

	// Send: workers not connected → all fail.
	rec = ts.do("POST", "/api/fanout/groups/"+groupID+"/send", `{"data":"echo hello\n"}`, adm)
	if rec.Code != 200 {
		t.Fatalf("send status = %d, body=%s", rec.Code, rec.Body.String())
	}
	result := decodeBody(t, rec.Body.String()).(map[string]any)
	if result["group_id"] != groupID {
		t.Fatalf("send group_id = %v", result["group_id"])
	}
	results := result["results"].([]any)
	if len(results) != 2 {
		t.Fatalf("results len = %d", len(results))
	}
	for _, r := range results {
		if r.(map[string]any)["ok"].(bool) {
			t.Fatalf("expected all sessions failed: %+v", r)
		}
	}
	failed := result["failed_sessions"].([]any)
	if len(failed) != 2 {
		t.Fatalf("failed_sessions = %v", failed)
	}

	// Delete → 204, then gone from list.
	rec = ts.do("DELETE", "/api/fanout/groups/"+groupID, "", adm)
	if rec.Code != 204 {
		t.Fatalf("delete status = %d", rec.Code)
	}
	rec = ts.do("GET", "/api/fanout/groups", "", adm)
	for _, g := range decodeBody(t, rec.Body.String()).([]any) {
		if g.(map[string]any)["group_id"] == groupID {
			t.Fatal("group still present after delete")
		}
	}
}

func TestFanoutCreateExceedsMaxSize(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	ids := make([]string, 0, 60)
	for i := 0; i < 60; i++ {
		ids = append(ids, fmt.Sprintf(`"w%d"`, i))
	}
	body := `{"name":"big","worker_ids":[` + strings.Join(ids, ",") + `]}`
	rec := ts.do("POST", "/api/fanout/groups", body, adminHeaders())
	if rec.Code != 400 {
		t.Fatalf("status = %d, want 400", rec.Code)
	}
	errMsg := decodeBody(t, rec.Body.String()).(map[string]any)["error"].(string)
	if !strings.Contains(strings.ToLower(errMsg), "exceeds max") {
		t.Fatalf("error = %q", errMsg)
	}
}

func TestFanoutCreateInvalidErrorPattern(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	rec := ts.do("POST", "/api/fanout/groups",
		`{"name":"g","worker_ids":["w1"],"error_pattern":"(unterminated"}`, adminHeaders())
	if rec.Code != 400 {
		t.Fatalf("status = %d, want 400 (body=%s)", rec.Code, rec.Body.String())
	}
}

func TestFanoutGrant(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	adm := adminHeaders()
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"grant-test","worker_ids":["w1"]}`, adm)
	groupID := decodeBody(t, rec.Body.String()).(map[string]any)["group_id"].(string)

	rec = ts.do("POST", "/api/fanout/groups/"+groupID+"/grants", `{"grantee":"other-user"}`, adm)
	if rec.Code != 204 {
		t.Fatalf("grant status = %d", rec.Code)
	}
}

func TestFanoutGlobalAdminCanCreateForPrivateAndPublicSessions(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("priv1", "alice", "private")
	ts.reg.add("pub1", "alice", "public")

	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["priv1"]}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("private status = %d, want 200 (body=%s)", rec.Code, rec.Body.String())
	}

	rec = ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["pub1"]}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("public status = %d, want 200 (body=%s)", rec.Code, rec.Body.String())
	}
}

func TestFanoutRejectsUnknownMembersByDefault(t *testing.T) {
	ts := newTestServer(t, nil)
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["future-worker"]}`, adminHeaders())
	if rec.Code != 400 || !strings.Contains(rec.Body.String(), "future-worker") {
		t.Fatalf("status/body = %d %s, want unknown-member refusal", rec.Code, rec.Body.String())
	}
}

func TestFanoutExplicitlyAllowsDormantMembers(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["future-worker"]}`, adminHeaders())
	if rec.Code != 200 {
		t.Fatalf("status = %d, body=%s", rec.Code, rec.Body.String())
	}
}

func TestFanoutGroupGrantDoesNotBypassSessionAuthorization(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("w1", "admin1", "private")
	creator := adminHeaders()
	grantee := map[string]string{"X-Subject": "view1", "X-Role": "viewer"}

	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1"]}`, creator)
	if rec.Code != http.StatusOK {
		t.Fatalf("create status/body = %d %s", rec.Code, rec.Body.String())
	}
	groupID := decodeBody(t, rec.Body.String()).(map[string]any)["group_id"].(string)
	if rec = ts.do("POST", "/api/fanout/groups/"+groupID+"/grants", `{"grantee":"view1"}`, creator); rec.Code != http.StatusNoContent {
		t.Fatalf("grant status/body = %d %s", rec.Code, rec.Body.String())
	}

	rec = ts.do("POST", "/api/fanout/groups/"+groupID+"/send", `{"data":"id"}`, grantee)
	if rec.Code != http.StatusForbidden || decode(t, rec.Body.Bytes())["detail"] != "global admin role required" {
		t.Fatalf("grantee send status/body = %d %s, want global-admin refusal", rec.Code, rec.Body.String())
	}
}

// governedGroup is a server that asks endpoint, with a connected worker w1 in the
// group whose id it returns.
func governedGroup(t *testing.T, endpoint *policyEndpoint) (*testServer, *fakeWorkerWS, string) {
	t.Helper()
	ts := newTestServer(t, governedBy(endpoint, nil))
	worker := ts.setupWorker(t, "w1")
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1"]}`, adminHeaders())
	groupID, _ := decode(t, rec.Body.Bytes())["group_id"].(string)
	if groupID == "" {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	return ts, worker, groupID
}

func sendToGroup(t *testing.T, ts *testServer, groupID string) map[string]any {
	t.Helper()
	rec := ts.do("POST", "/api/fanout/groups/"+groupID+"/send",
		`{"data":"id\n","quiesce_ms":1,"max_response_ms":200}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	return decode(t, rec.Body.Bytes())
}

func TestFanoutAsksThePolicyWebhook(t *testing.T) {
	endpoint := newPolicyEndpoint(t, "")
	ts, worker, groupID := governedGroup(t, endpoint)
	for answer, why := range map[string]string{
		"":                                    "Command blocked by fan-out policy",
		`{"action":"deny","reason":"frozen"}`: "frozen",
	} {
		endpoint.say(answer)
		got := sendToGroup(t, ts, groupID)
		if got["error"] != why || got["approval_required"] != false || worker.typed(t) != "" {
			t.Errorf("%q: %v, typed %q", answer, got, worker.typed(t))
		}
	}
	endpoint.say(`{"action":"allow"}`)
	if got := sendToGroup(t, ts, groupID); got["error"] != nil || worker.typed(t) != "id\n" {
		t.Errorf("%v, typed %q", got, worker.typed(t))
	}
}

func TestAHeldFanoutIsDecidedOverREST(t *testing.T) {
	endpoint := newPolicyEndpoint(t, `{"action":"hold"}`)
	ts, worker, groupID := governedGroup(t, endpoint)
	hold := func() string {
		got := sendToGroup(t, ts, groupID)
		id, _ := got["approval_id"].(string)
		if id == "" || got["approval_required"] != true || got["error"] != nil {
			t.Fatalf("%v", got)
		}
		return id
	}
	decide := func(id, how, who string) (int, map[string]any) {
		rec := ts.do("POST", "/api/approvals/"+id+"/"+how, "", as(who, "admin"))
		return rec.Code, decode(t, rec.Body.Bytes())
	}
	id := hold()
	if code, _ := decide(id, "approve", "admin1"); code != http.StatusForbidden {
		t.Errorf("approved by who sent it: %d", code)
	}
	if code, body := decide(id, "reject", "somebody-else"); code != 200 || !reflect.DeepEqual(body, map[string]any{"status": "rejected"}) {
		t.Errorf("reject: %d %v", code, body)
	}
	if code, body := decide(id, "approve", "somebody-else"); code != 400 || body["detail"] != "Approval request is not pending" {
		t.Errorf("approve after the rejection: %d %v", code, body)
	}

	id = hold()
	endpoint.say("")
	code, body := decide(id, "approve", "somebody-else")
	if code != 409 || body["detail"] != "Approval delivery refused: fanout_error:Command blocked by fan-out policy" {
		t.Errorf("approve while the policy does not answer: %d %v", code, body)
	}
	if worker.typed(t) != "" {
		t.Errorf("typed %q", worker.typed(t))
	}

	endpoint.say(`{"action":"hold"}`)
	code, body = decide(hold(), "approve", "somebody-else")
	if code != 200 || !reflect.DeepEqual(body, map[string]any{"status": "approved"}) || worker.typed(t) != "id\n" {
		t.Errorf("approve: %d %v, typed %q", code, body, worker.typed(t))
	}
}

func TestAnApprovedFanoutSaysWhomItMissed(t *testing.T) {
	ts, _, _ := governedGroup(t, newPolicyEndpoint(t, `{"action":"hold"}`))
	ts.reg.add("w2", "admin1", "public")
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1","w2"]}`, adminHeaders())
	groupID, _ := decode(t, rec.Body.Bytes())["group_id"].(string)
	id, _ := sendToGroup(t, ts, groupID)["approval_id"].(string)
	rec = ts.do("POST", "/api/approvals/"+id+"/approve", "", as("somebody-else", "admin"))
	if body := decode(t, rec.Body.Bytes()); rec.Code != 200 || body["detail"] != "fanout_partial_failure:w2" {
		t.Errorf("%d %v", rec.Code, body)
	}
}

func TestFanoutRequiresAuth(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	// No X-Subject header → anonymous → 401.
	for _, tc := range []struct{ method, path string }{
		{"POST", "/api/fanout/groups"},
		{"GET", "/api/fanout/groups"},
		{"DELETE", "/api/fanout/groups/x"},
		{"POST", "/api/fanout/groups/x/send"},
		{"POST", "/api/fanout/groups/x/grants"},
	} {
		rec := ts.do(tc.method, tc.path, "{not-json", nil)
		if rec.Code != 401 {
			t.Fatalf("%s %s status = %d, want 401", tc.method, tc.path, rec.Code)
		}
	}
}

func TestFanoutRequiresGlobalAdminBeforeParsingOrLookup(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	callers := []struct {
		name    string
		headers map[string]string
	}{
		{name: "viewer", headers: viewerHeaders()},
		{name: "operator", headers: map[string]string{"X-Subject": "op1", "X-Role": "operator"}},
		{name: "session-scoped-admin", headers: map[string]string{
			"X-Subject": "scoped1", "X-Role": "admin", "X-Admin-Session-Scope": "w1",
		}},
	}
	requests := []struct{ method, path string }{
		{"POST", "/api/fanout/groups"},
		{"GET", "/api/fanout/groups"},
		{"DELETE", "/api/fanout/groups/does-not-exist"},
		{"POST", "/api/fanout/groups/does-not-exist/send"},
		{"POST", "/api/fanout/groups/does-not-exist/grants"},
	}
	for _, caller := range callers {
		for _, req := range requests {
			t.Run(caller.name+"/"+req.method+req.path, func(t *testing.T) {
				rec := ts.do(req.method, req.path, "{not-json", caller.headers)
				if rec.Code != http.StatusForbidden || decode(t, rec.Body.Bytes())["detail"] != "global admin role required" {
					t.Fatalf("status/body = %d %s, want global-admin refusal", rec.Code, rec.Body.String())
				}
			})
		}
	}
}

func TestFanoutSendNotFound(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	rec := ts.do("POST", "/api/fanout/groups/does-not-exist/send", `{"data":"x"}`, adminHeaders())
	if rec.Code != 404 {
		t.Fatalf("status = %d, want 404", rec.Code)
	}
	errMsg := decodeBody(t, rec.Body.String()).(map[string]any)["error"].(string)
	if !strings.Contains(strings.ToLower(errMsg), "not found") {
		t.Fatalf("error = %q", errMsg)
	}
}

func TestFanoutDeleteBranches(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	adm := adminHeaders()

	// Missing group → 404.
	if rec := ts.do("DELETE", "/api/fanout/groups/nope", "", adm); rec.Code != 404 {
		t.Fatalf("delete missing status = %d, want 404", rec.Code)
	}

	// Non-creator (but grantee) → 403.
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1"]}`, adm)
	groupID := decodeBody(t, rec.Body.String()).(map[string]any)["group_id"].(string)
	// Grant view1 so GetGroup resolves for it, but it is not the creator.
	if rec := ts.do("POST", "/api/fanout/groups/"+groupID+"/grants", `{"grantee":"view1"}`, adm); rec.Code != 204 {
		t.Fatalf("grant status = %d", rec.Code)
	}
	if rec := ts.do("DELETE", "/api/fanout/groups/"+groupID, "", viewerHeaders()); rec.Code != 403 {
		t.Fatalf("delete by grantee status = %d, want 403 (body=%s)", rec.Code, rec.Body.String())
	}
}

func TestFanoutGrantBranches(t *testing.T) {
	ts := permissiveFanoutTestServer(t)
	adm := adminHeaders()

	// Missing group → 404.
	if rec := ts.do("POST", "/api/fanout/groups/nope/grants", `{"grantee":"x"}`, adm); rec.Code != 404 {
		t.Fatalf("grant missing status = %d, want 404", rec.Code)
	}

	// Non-creator grantee cannot grant further → 403.
	rec := ts.do("POST", "/api/fanout/groups", `{"name":"g","worker_ids":["w1"]}`, adm)
	groupID := decodeBody(t, rec.Body.String()).(map[string]any)["group_id"].(string)
	if rec := ts.do("POST", "/api/fanout/groups/"+groupID+"/grants", `{"grantee":"view1"}`, adm); rec.Code != 204 {
		t.Fatalf("first grant status = %d", rec.Code)
	}
	if rec := ts.do("POST", "/api/fanout/groups/"+groupID+"/grants", `{"grantee":"carol"}`, viewerHeaders()); rec.Code != 403 {
		t.Fatalf("grant by grantee status = %d, want 403 (body=%s)", rec.Code, rec.Body.String())
	}
}
