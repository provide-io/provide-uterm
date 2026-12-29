//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

type silentApprovalBrowser struct{}

func (*silentApprovalBrowser) SendText(context.Context, string) error { return nil }

func TestApprovals(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.reg.add("w1", "admin1", "public")
	worker := ts.setupWorker(t, "w1")
	submitter := &silentApprovalBrowser{}
	if _, err := ts.hub.RegisterBrowser(context.Background(), "w1", submitter, "admin", false); err != nil {
		t.Fatalf("register approval submitter: %v", err)
	}
	if ok, reason := ts.hub.TryAcquireWsHijack(context.Background(), "w1", submitter); !ok {
		t.Fatalf("acquire approval submitter: %s", reason)
	}
	generation, allowed := ts.hub.BrowserInputFence("w1", submitter)
	if !allowed {
		t.Fatal("approval submitter has no input fence")
	}
	future := ts.srv.clock.Wall() + 3600
	ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: "r1", WorkerID: "w1", SubmitterID: "someoneelse", Command: "ls", Status: hub.ApprovalPending, ExpiresAt: future, OriginBrowser: submitter, OriginGeneration: generation})
	ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: "own", WorkerID: "w1", SubmitterID: "admin1", Command: "rm", Status: hub.ApprovalPending, ExpiresAt: future})
	ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: "r2", WorkerID: "w1", SubmitterID: "x", Command: "y", Status: hub.ApprovalPending, ExpiresAt: future})

	// Viewer forbidden.
	if rec := ts.do("POST", "/api/approvals/r1/approve", "", viewerHeaders()); rec.Code != http.StatusForbidden {
		t.Fatalf("viewer approve: %d", rec.Code)
	}
	// Self-approval blocked.
	if rec := ts.do("POST", "/api/approvals/own/approve", "", adminHeaders()); rec.Code != http.StatusForbidden {
		t.Fatalf("self approve: %d", rec.Code)
	}
	// Approve someone else's → 200.
	if rec := ts.do("POST", "/api/approvals/r1/approve", "", adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("approve: %d %s", rec.Code, rec.Body.String())
	}
	// Second approve → 400 not pending.
	if rec := ts.do("POST", "/api/approvals/r1/approve", "", adminHeaders()); rec.Code != http.StatusBadRequest {
		t.Fatalf("re-approve: %d", rec.Code)
	}
	// Approve unknown → 404.
	if rec := ts.do("POST", "/api/approvals/ghost/approve", "", adminHeaders()); rec.Code != http.StatusNotFound {
		t.Fatalf("approve ghost: %d", rec.Code)
	}
	// A disconnected worker makes an approval terminally refused; the route
	// must not claim success or inject the command.
	ts.hub.Approvals.Add(&hub.ApprovalRequest{ID: "offline", WorkerID: "w1", SubmitterID: "someoneelse", Command: "offline-input", Status: hub.ApprovalPending, ExpiresAt: future, OriginBrowser: submitter, OriginGeneration: generation})
	if disconnected, err := ts.hub.DisconnectWorker(context.Background(), "w1"); err != nil || !disconnected {
		t.Fatalf("disconnect worker: disconnected=%t err=%v", disconnected, err)
	}
	beforeOfflineApproval := len(workerSent(worker))
	if rec := ts.do("POST", "/api/approvals/offline/approve", "", adminHeaders()); rec.Code != http.StatusConflict {
		t.Fatalf("offline approve: %d %s", rec.Code, rec.Body.String())
	}
	if got := len(workerSent(worker)); got != beforeOfflineApproval {
		t.Fatalf("offline approval touched worker: before=%d after=%d", beforeOfflineApproval, got)
	}
	if status := ts.hub.Approvals.Get("offline").Status; status != hub.ApprovalRefused {
		t.Fatalf("offline approval status = %q", status)
	}
	// Reject flow.
	if rec := ts.do("POST", "/api/approvals/r2/reject", "", adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("reject: %d", rec.Code)
	}
	if rec := ts.do("POST", "/api/approvals/r2/reject", "", adminHeaders()); rec.Code != http.StatusBadRequest {
		t.Fatalf("re-reject: %d", rec.Code)
	}
	if rec := ts.do("POST", "/api/approvals/ghost/reject", "", adminHeaders()); rec.Code != http.StatusNotFound {
		t.Fatalf("reject ghost: %d", rec.Code)
	}
}

func TestAPIKeys(t *testing.T) {
	ts := newTestServer(t, nil)
	// Viewer forbidden.
	if rec := ts.do("POST", "/api/keys", `{"name":"k","scopes":["viewer"]}`, viewerHeaders()); rec.Code != http.StatusForbidden {
		t.Fatalf("viewer create key: %d", rec.Code)
	}
	// Create ok.
	rec := ts.do("POST", "/api/keys", `{"name":"k","scopes":["viewer","operator"]}`, adminTenantHeaders("acme"))
	if rec.Code != http.StatusOK {
		t.Fatalf("create key: %d %s", rec.Code, rec.Body.String())
	}
	body := decode(t, rec.Body.Bytes())
	if body["key"] == nil || body["key_id"] == nil {
		t.Fatalf("key body: %v", body)
	}
	keyID, _ := body["key_id"].(string)
	// List.
	if rec := ts.do("GET", "/api/keys", "", adminHeaders()); rec.Code != http.StatusOK || len(decodeArray(t, rec.Body.Bytes())) != 1 {
		t.Fatalf("list keys: %d %s", rec.Code, rec.Body.String())
	}
	// Revoke ok + unknown.
	if rec := ts.do("DELETE", "/api/keys/"+keyID, "", adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("revoke: %d", rec.Code)
	}
	if rec := ts.do("DELETE", "/api/keys/ghost", "", adminHeaders()); rec.Code != http.StatusNotFound {
		t.Fatalf("revoke ghost: %d", rec.Code)
	}

	// Validation branches.
	bad := []struct {
		body string
	}{
		{`{"scopes":["viewer"]}`},                             // no name
		{`{"name":"k"}`},                                      // no scopes
		{`{"name":"k","scopes":"x"}`},                         // scopes not list
		{`{"name":"k","scopes":[]}`},                          // empty scopes
		{`{"name":"k","scopes":["nope"]}`},                    // invalid scope
		{`{"name":"k","scopes":["viewer"],"expires_in_s":5}`}, // too short
	}
	for _, c := range bad {
		if rec := ts.do("POST", "/api/keys", c.body, adminHeaders()); rec.Code != http.StatusUnprocessableEntity {
			t.Fatalf("expected 422 for %s got %d", c.body, rec.Code)
		}
	}

	// Disabled → 403.
	disabled := newTestServer(t, func(cfg *serverconfig.UtermServerConfig, _ *Deps) {
		cfg.Auth.APIKeysEnabled = false // pragma: allowlist secret
	})
	if rec := disabled.do("GET", "/api/keys", "", adminHeaders()); rec.Code != http.StatusForbidden {
		t.Fatalf("disabled keys: %d", rec.Code)
	}
}

// adminTenantHeaders is an admin principal scoped to a single tenant.
func adminTenantHeaders(tenant string) map[string]string {
	return map[string]string{"X-Subject": "admin1", "X-Role": "admin", "X-Tenant": tenant}
}

func TestAPIKeysTenantScoped(t *testing.T) {
	ts := newTestServer(t, nil)
	acme := adminTenantHeaders("acme")
	beta := adminTenantHeaders("beta")

	// A tenant admin mints a key bound to their own tenant.
	rec := ts.do("POST", "/api/keys", `{"name":"acme-k","scopes":["viewer"]}`, acme)
	if rec.Code != http.StatusOK {
		t.Fatalf("tenant create: %d %s", rec.Code, rec.Body.String())
	}
	created := decode(t, rec.Body.Bytes())
	if created["tenant_id"] != "acme" {
		t.Fatalf("expected tenant_id acme, got %v", created["tenant_id"])
	}
	acmeKeyID, _ := created["key_id"].(string)

	// A client-supplied tenant_id in the body is rejected.
	if rec := ts.do("POST", "/api/keys", `{"name":"x","scopes":["viewer"],"tenant_id":"acme"}`, acme); rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("expected 422 for client tenant_id, got %d", rec.Code)
	}

	// A different tenant's key.
	if rec := ts.do("POST", "/api/keys", `{"name":"beta-k","scopes":["viewer"]}`, beta); rec.Code != http.StatusOK {
		t.Fatalf("beta create: %d", rec.Code)
	}

	// A tenant admin lists only their own tenant's keys.
	acmeList := decodeArray(t, ts.do("GET", "/api/keys", "", acme).Body.Bytes())
	if len(acmeList) != 1 {
		t.Fatalf("acme list = %v", acmeList)
	}
	if row, _ := acmeList[0].(map[string]any); row["name"] != "acme-k" || row["tenant_id"] != "acme" {
		t.Fatalf("acme list row = %v", acmeList[0])
	}

	// A cross-tenant revoke reads back as unknown (404); the owner can revoke.
	if rec := ts.do("DELETE", "/api/keys/"+acmeKeyID, "", beta); rec.Code != http.StatusNotFound {
		t.Fatalf("cross-tenant revoke = %d", rec.Code)
	}
	if rec := ts.do("DELETE", "/api/keys/"+acmeKeyID, "", acme); rec.Code != http.StatusOK {
		t.Fatalf("owner revoke = %d", rec.Code)
	}

	// A system admin (no tenant) sees every tenant's keys.
	sysList := decodeArray(t, ts.do("GET", "/api/keys", "", adminHeaders()).Body.Bytes())
	if len(sysList) != 2 {
		t.Fatalf("system admin list = %d keys, want 2", len(sysList))
	}
}

func TestProfiles(t *testing.T) {
	dir := t.TempDir()
	store := serverconfig.NewFileProfileStore(dir)
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Profiles = store
	})

	// Create (admin).
	rec := ts.do("POST", "/api/profiles", `{"name":"p1","connector_type":"ssh","host":"h","port":22}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("create profile: %d %s", rec.Code, rec.Body.String())
	}
	id, _ := decode(t, rec.Body.Bytes())["profile_id"].(string)
	if id == "" {
		t.Fatalf("no profile id")
	}
	// List.
	if rec := ts.do("GET", "/api/profiles", "", adminHeaders()); rec.Code != http.StatusOK || len(decodeArray(t, rec.Body.Bytes())) != 1 {
		t.Fatalf("list profiles: %d %s", rec.Code, rec.Body.String())
	}
	// Get ok + unknown.
	if rec := ts.do("GET", "/api/profiles/"+id, "", adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("get profile: %d", rec.Code)
	}
	if rec := ts.do("GET", "/api/profiles/ghost", "", adminHeaders()); rec.Code != http.StatusNotFound {
		t.Fatalf("get ghost: %d", rec.Code)
	}
	// Update.
	if rec := ts.do("PUT", "/api/profiles/"+id, `{"name":"renamed"}`, adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("update: %d %s", rec.Code, rec.Body.String())
	}
	// Connect (creates a session).
	if rec := ts.do("POST", "/api/profiles/"+id+"/connect", `{"password":"pw"}`, adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("connect: %d %s", rec.Code, rec.Body.String())
	}
	// Delete.
	if rec := ts.do("DELETE", "/api/profiles/"+id, "", adminHeaders()); rec.Code != http.StatusOK {
		t.Fatalf("delete: %d", rec.Code)
	}
	// No store → 503.
	nostore := newTestServer(t, nil)
	if rec := nostore.do("GET", "/api/profiles", "", adminHeaders()); rec.Code != http.StatusServiceUnavailable {
		t.Fatalf("no store: %d", rec.Code)
	}
}

func TestQuickConnect(t *testing.T) {
	ts := newTestServer(t, nil)
	// Viewer forbidden.
	if rec := ts.do("POST", "/api/connect", `{"connector_type":"ssh"}`, viewerHeaders()); rec.Code != http.StatusForbidden {
		t.Fatalf("viewer connect: %d", rec.Code)
	}
	// Admin ok.
	rec := ts.do("POST", "/api/connect", `{"connector_type":"telnet","host":"h","display_name":"d"}`, adminHeaders())
	if rec.Code != http.StatusOK {
		t.Fatalf("quick connect: %d %s", rec.Code, rec.Body.String())
	}
	body := decode(t, rec.Body.Bytes())
	if body["session_id"] == nil || body["url"] == nil {
		t.Fatalf("connect body: %v", body)
	}
	assertConnectAnswer(t, ts, body)
}

// assertConnectAnswer checks what quick connect and a profile's connect have in
// common: the session is asked to start, and the answer is its whole status
// with the page's address added.
func assertConnectAnswer(t *testing.T, ts *testServer, body map[string]any) {
	t.Helper()
	created := ts.reg.created[len(ts.reg.created)-1]
	if created["auto_start"] != true {
		t.Errorf("auto_start asked for = %v, want true", created["auto_start"])
	}
	st, err := ts.reg.GetSession(context.Background(), body["session_id"].(string))
	if err != nil {
		t.Fatal(err)
	}
	raw, err := json.Marshal(st)
	if err != nil {
		t.Fatal(err)
	}
	want := decode(t, raw)
	want["url"] = "/app/session/" + st.SessionID
	if !reflect.DeepEqual(body, want) {
		t.Errorf("answer = %v\nwant %v", body, want)
	}
}
