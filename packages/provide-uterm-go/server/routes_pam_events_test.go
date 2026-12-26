//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"net/http"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

const pamEventsPath = "/api/pam-events"

func TestALoginThatAnotherServerTellsOf(t *testing.T) {
	ts := newTestServer(t, nil)
	who := operatorHeaders()
	who["X-Tenant"] = "acme"
	for _, row := range []struct {
		body, answer string
		status       int
	}{
		{`{"event":"open","username":"ada","tty":"/dev/pts/3","mode":"capture"}`, `{"action":"created","ok":true,"session_id":"pam-ada-3"}`, 200},
		{`{"event":"open","username":7}`, `{"action":"created","ok":true,"session_id":"pam-7-tty"}`, 200},
		{`{"event":"close","username":"ada","tty":"tty/!"}`, `{"action":"deleted","ok":true,"session_id":"pam-ada-tty"}`, 200},
		{`{"event":true,"username":"ada"}`, `{"error":"unknown_event","event":"True"}`, 422},
		{`{"username":"ada"}`, `{"error":"unknown_event","event":""}`, 422},
		{`{"event":"open","username":0}`, `{"error":"missing_username"}`, 422},
	} {
		if got := ts.do("POST", pamEventsPath, row.body, who); got.Code != row.status || strings.TrimSpace(got.Body.String()) != row.answer {
			t.Errorf("%s: %d %s", row.body, got.Code, got.Body)
		}
	}
	if len(ts.reg.created) != 2 || len(ts.reg.deleted) != 0 {
		t.Fatalf("made %v, removed %v", ts.reg.created, ts.reg.deleted)
	}
	if want := map[string]any{
		"session_id": "pam-ada-3", "display_name": "ada (/dev/pts/3)", "connector_type": "shell",
		"connector_config": map[string]any{}, "input_mode": "open", "auto_start": false, "ephemeral": false,
		"tags": []any{"pam", "capture", "ada"}, "recording_enabled": false, "owner": "ada", "tenant_id": "acme",
		"visibility": "operator",
	}; !reflect.DeepEqual(ts.reg.created[0], want) {
		t.Errorf("made %v", ts.reg.created[0])
	}
	if name, tags := ts.reg.created[1]["display_name"], ts.reg.created[1]["tags"]; name != "7 (pam)" ||
		!reflect.DeepEqual(tags, []any{"pam", "notify", "7"}) {
		t.Errorf("made %v, tagged %v", name, tags)
	}
}

// makesNothing is a policy that lets nobody make a session.
type makesNothing struct {
	serverauth.LocalAuthorizationProvider
}

func (makesNothing) CanCreateSession(*serverauth.Principal) bool { return false }

func TestALoginThatCannotBeShown(t *testing.T) {
	ts := newTestServer(t, nil)
	const login = `{"event":"open","username":"ada"}`
	told := func(event string, who map[string]string) int {
		return ts.do("POST", pamEventsPath, strings.Replace(login, "open", event, 1), who).Code
	}
	if got := ts.do("POST", pamEventsPath, login, viewerHeaders()); got.Code != http.StatusForbidden ||
		decode(t, got.Body.Bytes())["detail"] != "insufficient role privileges" {
		t.Errorf("a viewer: %d %s", got.Code, got.Body)
	}
	refusing := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) {
		deps.Authz = serverauth.NewAuthorizationServiceWith(makesNothing{})
	})
	if got := refusing.do("POST", pamEventsPath, login, operatorHeaders()); got.Code != http.StatusForbidden ||
		decode(t, got.Body.Bytes())["detail"] != "insufficient privileges" {
		t.Errorf("an operator whom a policy lets make nothing: %d %s", got.Code, got.Body)
	}
	ts.reg.createErr = &SessionValidationError{Msg: "no such name"}
	if got := told("open", adminHeaders()); got != http.StatusUnprocessableEntity {
		t.Errorf("a name that no session has: %d", got)
	}
	ts.reg.createErr = &SessionConflictError{Msg: "taken"}
	if got := told("open", adminHeaders()); got != http.StatusConflict {
		t.Errorf("an id that is taken: %d", got)
	}
	ts.reg.add("pam-ada-tty", "ada", "operator")
	ts.reg.deleteErr = errors.New("no")
	if opened, closed := told("open", adminHeaders()), told("close", adminHeaders()); opened != http.StatusOK || closed != http.StatusInternalServerError {
		t.Errorf("a login that is there: %d, and its end: %d", opened, closed)
	}
}

func TestWhatIsThereAfterARestart(t *testing.T) {
	always := []any{
		"tunnel_tokens", "webhook_registrations", "fanout_groups", "approvals", "leases",
		"live_session_arbitration", "session_registry_runtime_state",
	}
	const note = "SQLite mode persists only the resume-token store"
	for _, row := range []struct {
		backend, name string
		gateways      []serverconfig.GatewayConfig
		kept, lost    []any
		note          string
	}{
		{"", "memory", nil, []any{}, always, note + " wired into the factory."},
		{"sqlite", "sqlite", nil, []any{"resume_tokens"}, always, note + " wired into the factory."},
		{"memory", "memory", []serverconfig.GatewayConfig{{ID: "office"}}, []any{}, append(slices.Clone(always), "ssh_keys"), note + " and the registered SSH keys."},
		{"sqlite", "sqlite", []serverconfig.GatewayConfig{{ID: "office"}}, []any{"resume_tokens", "ssh_keys"}, always, note + " and the registered SSH keys."},
	} {
		ts := newTestServer(t, nil)
		ts.srv.cfg.ControlPlane.Backend, ts.srv.cfg.Auth.Gateways = row.backend, row.gateways
		got := decode(t, ts.do("GET", "/api/durability/capabilities", "", viewerHeaders()).Body.Bytes())
		if want := map[string]any{
			"control_plane_backend": row.name, "durable_state": row.kept, "process_local_state": row.lost, "ha_safe": false,
			"notes": []any{
				row.note, "Session records, approvals, and hijack leases are in-memory and are lost on restart.",
				"Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
				"Run one active FastAPI control-plane instance, or use the durable backend for HA deployments.",
			},
		}; !reflect.DeepEqual(got, want) {
			t.Errorf("%q, %d gateways: %v", row.backend, len(row.gateways), got)
		}
	}
}
