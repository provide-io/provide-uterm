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
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/grpc"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
)

const doorLease = "00000000-0000-0000-0000-0000000000ab"

// policyAnswers is a policy service's answer for each capability; no to another.
type policyAnswers struct {
	serverauth.LocalAuthorizationProvider
	yes map[string]bool
}

func (a policyAnswers) HasCapability(_ *serverauth.Principal, capability string) bool {
	return a.yes[capability]
}

func (a policyAnswers) CanMutateSession(_ *serverauth.Principal, _ *serverconfig.SessionDefinition, capability string) bool {
	return a.yes[capability]
}

// endOfVnc is how the VNC socket at path ends, which has shown nothing: the code and
// reason, or the HTTP status where there is no socket.
func endOfVnc(t *testing.T, base, path string, headers map[string]string) (int, string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	header := http.Header{}
	for name, value := range headers {
		header.Set(name, value)
	}
	socket, answer, err := websocket.Dial(ctx, base+path, &websocket.DialOptions{HTTPHeader: header})
	if err != nil {
		if answer == nil {
			t.Fatal(err)
		}
		return answer.StatusCode, ""
	}
	defer func() { _ = socket.CloseNow() }()
	_, shown, err := socket.Read(ctx)
	var end websocket.CloseError
	if !errors.As(err, &end) {
		t.Fatalf("%q, %v", shown, err)
	}
	return int(end.Code), end.Reason
}

// countVncDials lets no console be reached, and counts who tries.
func countVncDials(t *testing.T) *int {
	t.Helper()
	before, dialled := humanVncDial, 0
	t.Cleanup(func() { humanVncDial = before })
	humanVncDial = func(context.Context, *Server, *graphical.Definition) (grpc.ClientConnInterface, string, func() error, *consoleRefusal) {
		dialled++
		return nil, "", nil, &consoleRefusal{detail: "nobody there"}
	}
	return &dialled
}

// TestVncDoorCorpus replays vncdoor_golden: who gets to a console over the socket.
func TestVncDoorCorpus(t *testing.T) {
	var rows []struct {
		Who *struct {
			Subject, Role string
			Scopes        []string
		}
		Link          *string
		Session       bool
		Lease         string
		LeaseOf       *string `json:"lease_of"`
		SessionTenant *string `json:"session_tenant"`
		LeaseTenant   string  `json:"lease_tenant"`
		Policy        json.RawMessage
		Dialled       bool
		Close         [2]any
		Attach        int
	}
	decodeCorpus(t, "vncdoor", "cases", &rows)
	replayed := 0
	for i, row := range rows {
		// Sessions and leases that belong to a tenant are a port of their own.
		if row.LeaseTenant != "acme" || row.SessionTenant == nil || *row.SessionTenant != "acme" {
			continue
		}
		replayed++
		ts := attachTestServer(t, memoryTarget("gt-mem", "acme"), litevirtTarget("gt-lv", "acme", "127.0.0.1:1"))
		if string(row.Policy) != "null" {
			answers := policyAnswers{}
			_ = json.Unmarshal(row.Policy, &answers.yes) // "error" is a service that says nothing
			ts.srv.deps.Authz = serverauth.NewAuthorizationServiceWith(answers)
		}
		ts.setupWorker(t, "s1")
		delete(ts.reg.defs, "s1")
		if row.Session {
			ts.reg.add("s1", "alice", "private")
		}
		ts.srv.deps.TunnelStore.PutToken("s1", tunnel.TokenRecord{
			ControlTokenHash: tunnel.HashToken("control"), ShareTokenHash: tunnel.HashToken("share"), ExpiresAt: farFuture,
		})
		if row.Lease != "none" {
			now := ts.srv.clock.Monotonic()
			ends := map[string]float64{"live": now + 600, "expired": now - 60}[row.Lease]
			ts.hub.Registry.Get("s1").HijackSession = &hub.HijackSession{
				HijackID: doorLease, Owner: "page", AcquiredBy: row.LeaseOf, AcquiredAt: now - 120, LeaseExpiresAt: ends, LastHeartbeat: now - 60,
			}
		}
		headers := map[string]string{}
		if row.Who != nil {
			headers = map[string]string{"X-Subject": row.Who.Subject, "X-Role": row.Who.Role, "X-Tenant": "acme"}
			if len(row.Who.Scopes) > 0 {
				headers["X-Scopes"] = strings.Join(row.Who.Scopes, ",")
			}
		}
		if row.Link != nil {
			headers["Cookie"] = "uterm_tunnel_s1=" + *row.Link
		}
		dialled := countVncDials(t)
		base, stop := wsServer(t, ts)
		code, reason := endOfVnc(t, base, vncPath("s1", doorLease, "gt-lv"), headers)
		stop()
		wantReason, _ := row.Close[1].(string)
		if float64(code) != row.Close[0] || reason != wantReason || (*dialled == 1) != row.Dialled {
			t.Errorf("row %d: %d %q, dialled %d times, want %v", i, code, reason, *dialled, row.Close)
		}
		if rec := ts.do("POST", "/worker/s1/gui/attach", `{"target_id":"gt-mem"}`, headers); rec.Code != row.Attach {
			t.Errorf("row %d: attach is %d %s, want %d", i, rec.Code, rec.Body, row.Attach)
		}
	}
	if replayed == 0 {
		t.Fatal("no rows")
	}
}
