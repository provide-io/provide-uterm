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
	"sync"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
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
	ts.srv.egress = NewEgressGuard(fixedResolver("93.184.216.34", "2606:2800:220:1::1"), nil)
	dials := recordConsoleDials(t)
	rec := ts.do("POST", "/worker/w1/gui/attach", `{"target_id":"vm"}`, tenantHeaders("admin", "acme"))
	if got := dials(); rec.Code != http.StatusBadGateway || len(got) != 2 ||
		got[0] != "93.184.216.34:5900" || got[1] != "[2606:2800:220:1::1]:5900" {
		t.Errorf("%d, dialled %v", rec.Code, got)
	}
}
