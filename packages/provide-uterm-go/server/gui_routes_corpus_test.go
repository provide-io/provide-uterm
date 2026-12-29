//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// playedConsole keeps what is done to it, as the corpus writes it down.
type playedConsole struct {
	gui.GraphicalSession
	calls []any
}

func (c *playedConsole) InjectPointer(x, y int, mask uint8) error {
	c.calls = append(c.calls, []any{"pointer", float64(x), float64(y), float64(mask)})
	return nil
}

func (c *playedConsole) InjectKey(sym uint32, down bool) error {
	c.calls = append(c.calls, []any{"key", float64(sym), down})
	return nil
}

func (c *playedConsole) Close() error { return nil }

// attachesNothing is a policy that lets nobody attach a console, and else decides as the
// roles say. The gate of the route turns a viewer away before anybody asks.
type attachesNothing struct {
	serverauth.LocalAuthorizationProvider
}

func (attachesNothing) HasCapability(p *serverauth.Principal, capability string) bool {
	return capability != "graphical.session.attach" && serverauth.LocalAuthorizationProvider{}.HasCapability(p, capability)
}

// TestGUIRoutesCorpus replays guiroutes_golden § cases: what each route of a console
// answers, and what it does to the console.
func TestGUIRoutesCorpus(t *testing.T) {
	var rows []struct {
		Name, Path string
		Allow      *bool
		Tenant     json.RawMessage
		Body       json.RawMessage
		BadJSON    bool  `json:"bad_json"`
		HasLease   *bool `json:"has_lease"`
		Attached   bool
		AcquiredBy json.RawMessage `json:"acquired_by"`
		Status     int
		Response   map[string]any
		Calls      []any
	}
	decodeCorpus(t, "guiroutes", "cases", &rows)
	if len(rows) == 0 {
		t.Fatal("there are no rows")
	}
	for _, row := range rows {
		ts := attachTestServer(t, memoryTarget("gt-mem", "acme"), memoryTarget("gt-other", "globex"))
		ts.setupWorker(t, "gui-worker")
		if strings.Contains(row.Name, "nobody speaks yet") {
			continue // This port speaks it.
		}
		tenant := "acme"
		if row.Tenant != nil {
			tenant = ""
			_ = json.Unmarshal(row.Tenant, &tenant)
		}
		ts.reg.inTenant("gui-worker", &tenant)
		if row.Allow != nil && !*row.Allow {
			ts.srv.deps.Authz = serverauth.NewAuthorizationServiceWith(attachesNothing{})
		}
		lease := "00000000-0000-0000-0000-000000000000"
		if row.HasLease == nil || *row.HasLease {
			var holder *string
			_ = json.Unmarshal(row.AcquiredBy, &holder)
			if ok, why, err := ts.hub.TryAcquireRestHijack(t.Context(), "gui-worker", "a", 60, lease, 1, holder); !ok || err != nil {
				t.Fatal(why, err)
			}
		}
		console := &playedConsole{GraphicalSession: gui.NewMemoryGraphicalSession(6, 4), calls: []any{}}
		if row.Attached && !ts.hub.Registry.AttachConsole("gui-worker", console, nil) {
			t.Fatal("not attached")
		}
		body := string(row.Body)
		if row.BadJSON {
			body = "{"
		}
		method := "POST"
		if strings.HasSuffix(row.Path, "/screenshot") {
			method = "GET"
		}
		path := strings.NewReplacer("{worker_id}", "gui-worker", "{hijack_id}", lease).Replace(row.Path)
		rec := ts.do(method, path, body, tenantHeaders("admin", tenant))
		got := decode(t, rec.Body.Bytes())
		if at, ok := got["lease_expires_at"].(float64); ok && at > 0 {
			got["lease_expires_at"] = "<a time>"
		}
		// How a picture is packed is each port's own affair.
		if picture, ok := got["screenshot"].(string); ok && picture != "" {
			got["screenshot"] = row.Response["screenshot"]
		}
		if rec.Code != row.Status || !reflect.DeepEqual(got, row.Response) || !reflect.DeepEqual(console.calls, row.Calls) {
			t.Errorf("%s: %d %v %v, want %d %v %v", row.Name, rec.Code, got, console.calls, row.Status, row.Response, row.Calls)
		}
	}
}
