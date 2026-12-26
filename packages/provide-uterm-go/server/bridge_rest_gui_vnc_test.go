//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// vncPath builds GET /worker/{wid}/hijack/{hid}/gui/vnc?target_id=...
func vncPath(workerID, hijackID, targetID string) string {
	p := "/worker/" + workerID + "/hijack/" + hijackID + "/gui/vnc"
	if targetID != "" {
		p += "?target_id=" + targetID
	}
	return p
}

// humanVncServer seeds a graphical target, acquires a hijack as acme-admin (u1),
// and returns the server + hijack id.
func humanVncServer(t *testing.T, targets ...*graphical.Definition) (*testServer, string) {
	t.Helper()
	ts := attachTestServer(t, targets...)
	ts.setupWorker(t, "w1")
	ts.reg.inTenant("w1", new("acme"))
	hdr := tenantHeaders("admin", "acme") // X-Subject=u1
	rec := ts.do("POST", "/worker/w1/hijack/acquire", `{"owner":"vnc","lease_s":120}`, hdr)
	if rec.Code != http.StatusOK {
		t.Fatalf("acquire: %d %s", rec.Code, rec.Body.String())
	}
	hid, _ := decode(t, rec.Body.Bytes())["hijack_id"].(string)
	if hid == "" {
		t.Fatalf("no hijack id")
	}
	return ts, hid
}

func litevirtTarget(id, tenant, endpoint string) *graphical.Definition {
	return &graphical.Definition{
		TargetID: id, TenantID: tenant, Protocol: graphical.ProtocolLitevirt,
		Endpoint: strPtrLocal(endpoint), Width: 64, Height: 48,
		Config: map[string]any{"vm_name": "vm1", "insecure_no_tls": true},
	}
}

// Whatever is wrong with the target, the page is told the one thing: there is no
// console. None is dialled, except where only the dial can tell.
func TestThereIsNoConsoleForAPerson(t *testing.T) {
	metadata := litevirtTarget("gt-meta", "acme", "169.254.169.254:443")
	metadata.Config = map[string]any{"vm_name": "vm1"}
	rfb := &graphical.Definition{
		TargetID: "gt-rfb", TenantID: "acme", Protocol: graphical.ProtocolRfb,
		Endpoint: strPtrLocal("127.0.0.1:5900"), Width: 64, Height: 48,
	}
	ts, hid := humanVncServer(t, memoryTarget("gt-mem", "acme"), rfb, metadata,
		litevirtTarget("gt-other", "globex", "127.0.0.1:1"), litevirtTarget("gt-dead", "acme", "127.0.0.1:1"))
	base, stop := wsServer(t, ts)
	defer stop()
	for _, target := range []string{"", "nope", "gt-other", "gt-mem", "gt-rfb", "gt-meta", "gt-dead"} {
		code, reason := endOfVnc(t, base, vncPath("w1", hid, target), tenantHeaders("admin", "acme"))
		if code != 1013 || reason != vncNoUpstream {
			t.Errorf("target %q: %d %q", target, code, reason)
		}
	}
	// Whoever is of no tenant has no targets.
	ts.reg.inTenant("w1", nil)
	ts.do("POST", "/worker/w1/hijack/"+hid+"/release", "", as("u1", "admin"))
	nobodys := acquireLease(t, ts, "w1", as("u1", "admin"))
	code, reason := endOfVnc(t, base, vncPath("w1", nobodys, "gt-dead"), as("u1", "admin"))
	if code != 1013 || reason != vncNoUpstream {
		t.Errorf("without a tenant: %d %q", code, reason)
	}
}

func TestThereIsNoConsoleWithoutTheTargets(t *testing.T) {
	ts := failingTargetsServer(t)
	hid := acquireLease(t, ts, "w1", tenantHeaders("admin", "acme"))
	base, stop := wsServer(t, ts)
	defer stop()
	if code, reason := endOfVnc(t, base, vncPath("w1", hid, "gt-x"), tenantHeaders("admin", "acme")); code != 1013 || reason != vncNoUpstream {
		t.Errorf("%d %q", code, reason)
	}
}

func TestAVncRequestThatIsNoSocketIsAnsweredInHTTP(t *testing.T) {
	ts, hid := humanVncServer(t)
	if rec := ts.do("GET", vncPath("bad%20id", hid, "gt-mem"), "", tenantHeaders("admin", "acme")); rec.Code != http.StatusUnprocessableEntity {
		t.Errorf("a bad worker id: %d", rec.Code)
	}
	if rec := ts.do("GET", vncPath("w1", hid, "gt-mem"), "", tenantHeaders("admin", "acme")); rec.Code != http.StatusUpgradeRequired {
		t.Errorf("no upgrade: %d", rec.Code)
	}
}

func TestPrincipalPolicyRole(t *testing.T) {
	if principalPolicyRole(&serverauth.Principal{Roles: serverauth.NewSet("viewer")}) != "viewer" {
		t.Fatal("viewer")
	}
	if principalPolicyRole(&serverauth.Principal{Roles: serverauth.NewSet("operator")}) != "operator" {
		t.Fatal("operator")
	}
	if principalPolicyRole(&serverauth.Principal{Roles: serverauth.NewSet("admin", "viewer")}) != "admin" {
		t.Fatal("admin ranks highest")
	}
}
