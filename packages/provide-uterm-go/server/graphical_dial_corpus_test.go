//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// recordConsoleDials makes every console unreachable and returns the addresses
// that were tried.
func recordConsoleDials(t *testing.T) func() []string {
	t.Helper()
	var mu sync.Mutex
	var dialled []string
	orig := dialConsole
	dialConsole = func(_ context.Context, _, address string) (net.Conn, error) {
		mu.Lock()
		defer mu.Unlock()
		dialled = append(dialled, address)
		return nil, errors.New("refused")
	}
	t.Cleanup(func() { dialConsole = orig })
	return func() []string {
		mu.Lock()
		defer mu.Unlock()
		return dialled
	}
}

// TestVNCUpstreamCorpus replays security_connectors_golden.json through the
// console attach, for both protocols this port dials: a caller reaches only its
// own tenant's targets, and only at an address the egress guard saw.
func TestVNCUpstreamCorpus(t *testing.T) {
	var section struct {
		Resolver map[string][]string
		Targets  []json.RawMessage
		Cases    []struct {
			Tenant       *string
			TargetID     *string `json:"target_id"`
			BlockPrivate bool    `json:"block_private"`
			Dialled      *string
		}
	}
	securityConnectorsCorpus(t, "vnc_upstream", &section)
	if len(section.Cases) == 0 || len(section.Targets) == 0 {
		t.Fatal("vnc_upstream has no rows")
	}
	for _, protocol := range []string{graphical.ProtocolRfb, graphical.ProtocolLitevirt} {
		for i, row := range section.Cases {
			var targets []*graphical.Definition
			for _, raw := range section.Targets {
				target := graphical.NewDefinition()
				if err := json.Unmarshal(raw, target); err != nil {
					t.Fatal(err)
				}
				if target.Protocol == graphical.ProtocolRfb {
					target.Protocol = protocol
				}
				targets = append(targets, target)
			}
			ts := attachTestServer(t, targets...)
			ts.setupWorker(t, "w1")
			if row.Tenant != nil && *row.Tenant != "" {
				ts.reg.inTenant("w1", row.Tenant)
			}
			ts.srv.cfg.Security.BlockPrivateConnectorTargets = row.BlockPrivate
			lookups := 0
			ts.srv.egress = NewEgressGuard(func(_ context.Context, host string) ([]string, error) {
				lookups++
				return section.Resolver[host], nil
			}, nil)
			dials := recordConsoleDials(t)

			headers := adminHeaders()
			if row.Tenant != nil {
				headers["X-Tenant"] = *row.Tenant
			}
			body, _ := json.Marshal(map[string]any{"target_id": row.TargetID})
			rec := ts.do("POST", "/worker/w1/gui/attach", string(body), headers)

			dialled := dials()
			memory := row.TargetID != nil && *row.TargetID == "acme-memory"
			if (rec.Code == http.StatusOK) != memory {
				t.Errorf("%s %d: %d %s", protocol, i, rec.Code, rec.Body.String())
			}
			if (len(dialled) > 0) != (row.Dialled != nil) {
				t.Errorf("%s %d: dialled %v, want %v", protocol, i, dialled, row.Dialled)
			}
			for _, address := range dialled {
				if row.Dialled != nil && address != *row.Dialled {
					t.Errorf("%s %d: dialled %s, want %s", protocol, i, address, *row.Dialled)
				}
			}
			if lookups > 1 {
				t.Errorf("%s %d: resolved %d times", protocol, i, lookups)
			}

			// A person at the VNC socket gets there and no farther.
			dials, who, name := recordConsoleDials(t), &serverauth.Principal{TenantID: row.Tenant}, ""
			if row.TargetID != nil {
				name = *row.TargetID
			}
			if target, err := ts.srv.humanVncTarget(who, name); err == nil {
				if _, refused := humanVncDial(t.Context(), ts.srv, target); refused == nil {
					t.Errorf("%d: a person has a console", i)
				}
			}
			if again := dials(); !slices.Equal(again, dialled) {
				t.Errorf("%d: dialled %v for a person, %v for an attach", i, again, dialled)
			}
		}
	}
}

// TestGUIAttachCorpus: an attach resolves the console's name once and tries the
// addresses that were checked, in order, and no others.
func TestGUIAttachCorpus(t *testing.T) {
	var upstream struct {
		Resolver map[string][]string
		Targets  []json.RawMessage
	}
	securityConnectorsCorpus(t, "vnc_upstream", &upstream)
	var rows []struct {
		BlockPrivate bool `json:"block_private"`
		Dialled      []string
		Status       int
		TargetID     string `json:"target_id"`
	}
	securityConnectorsCorpus(t, "gui_attach", &rows)
	if len(rows) == 0 {
		t.Fatal("gui_attach has no rows")
	}
	for _, row := range rows {
		var targets []*graphical.Definition
		for _, raw := range upstream.Targets {
			target := graphical.NewDefinition()
			if err := json.Unmarshal(raw, target); err != nil {
				t.Fatal(err)
			}
			targets = append(targets, target)
		}
		ts := attachTestServer(t, targets...)
		ts.setupWorker(t, "w1")
		ts.reg.inTenant("w1", new("acme"))
		ts.srv.cfg.Security.BlockPrivateConnectorTargets = row.BlockPrivate
		lookups := 0
		ts.srv.egress = NewEgressGuard(func(_ context.Context, host string) ([]string, error) {
			lookups++
			return upstream.Resolver[host], nil
		}, nil)
		dials := recordConsoleDials(t)
		body, _ := json.Marshal(map[string]any{"target_id": row.TargetID})
		rec := ts.do("POST", "/worker/w1/gui/attach", string(body), tenantHeaders("admin", "acme"))
		if got := dials(); rec.Code != row.Status || !slices.Equal(got, row.Dialled) || lookups > 1 {
			t.Errorf("%s (block_private %t): %d, dialled %v after %d lookups, want %d, %v",
				row.TargetID, row.BlockPrivate, rec.Code, got, lookups, row.Status, row.Dialled)
		}
	}
}

// TestGUILeaseCorpus: a console is read and driven by the principal its lease
// was acquired by, not by whoever knows the lease's id.
func TestGUILeaseCorpus(t *testing.T) {
	var rows []struct {
		AcquiredBy *string `json:"acquired_by"`
		Caller     *string
		Status     map[string]int
	}
	securityConnectorsCorpus(t, "gui_lease", &rows)
	if len(rows) == 0 {
		t.Fatal("gui_lease has no rows")
	}
	for _, row := range rows {
		ts := attachTestServer(t, memoryTarget("screen", "acme"))
		ts.setupWorker(t, "w1")
		ts.reg.inTenant("w1", new("acme"))
		if rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"screen"}`, tenantHeaders("admin", "acme")); rec.Code != http.StatusOK {
			t.Fatalf("attach: %d %s", rec.Code, rec.Body.String())
		}
		hijackID := acquireLease(t, ts, "w1", tenantHeaders("admin", "acme"))
		hs, err := ts.hub.GetRestSession(context.Background(), "w1", hijackID)
		if err != nil || hs == nil {
			t.Fatalf("lease: %v, %v", hs, err)
		}
		hs.AcquiredBy = row.AcquiredBy
		for op, want := range row.Status {
			method := "POST"
			if op == "screenshot" {
				method = "GET"
			}
			path := "/worker/w1/hijack/" + hijackID + "/gui/" + op
			var rec *httptest.ResponseRecorder
			if row.Caller != nil {
				who := tenantHeaders("admin", "acme")
				who["X-Subject"] = *row.Caller
				rec = ts.do(method, path, `{}`, who)
			} else {
				// No request gets here without a principal; the nearest is one
				// whose principal names nobody.
				rec = httptest.NewRecorder()
				nobody := &serverauth.Principal{TenantID: new("acme"), Roles: serverauth.NewSet("admin")}
				req := httptest.NewRequest(method, path, http.NoBody)
				req = req.WithContext(context.WithValue(req.Context(), ctxKeyPrincipal, nobody))
				req.SetPathValue("worker_id", "w1")
				req.SetPathValue("hijack_id", hijackID)
				if op == "screenshot" {
					ts.srv.handleHijackGUIScreenshot(rec, req)
				} else {
					ts.srv.requireGraphicalSession(rec, req, "w1", hijackID)
				}
			}
			if rec.Code != want {
				t.Errorf("%s: %d %s, want %d", op, rec.Code, rec.Body.String(), want)
			}
		}
	}
}

// Every checked address is tried before a console counts as unreachable.
func TestConsoleDialTriesEachCheckedAddress(t *testing.T) {
	endpoint := "vm.example:5900"
	ts := attachTestServer(t, &graphical.Definition{
		TargetID: "vm", TenantID: "acme", Protocol: graphical.ProtocolRfb, Endpoint: &endpoint, Width: 64, Height: 48,
	})
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	ts.srv.egress = NewEgressGuard(fixedResolver("93.184.216.34", "2606:2800:220:1::1"), nil)
	dials := recordConsoleDials(t)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"vm"}`, tenantHeaders("admin", "acme"))
	if got := dials(); rec.Code != http.StatusBadGateway || len(got) != 2 ||
		got[0] != "93.184.216.34:5900" || got[1] != "[2606:2800:220:1::1]:5900" {
		t.Errorf("%d, dialled %v", rec.Code, got)
	}
}
