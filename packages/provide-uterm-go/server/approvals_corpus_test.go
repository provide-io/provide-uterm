//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"reflect"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// TestApprovalDecisionsCorpus: nobody decides their own command, either way,
// and a refused decision leaves the request pending.
func TestApprovalDecisionsCorpus(t *testing.T) {
	var rows []struct {
		Decision, Submitter, Decider string
		SubmitterTenant              *string `json:"submitter_tenant"`
		DeciderTenant                *string `json:"decider_tenant"`
		HTTPStatus                   int     `json:"http_status"`
		Body                         map[string]any
		StatusAfter                  string `json:"status_after"`
	}
	decodeCorpus(t, "approvals", "decisions", &rows)
	for _, row := range rows {
		ts := newTestServer(t, nil)
		ts.setupWorker(t, "w1")
		who := as(row.Decider, "admin")
		if row.DeciderTenant != nil {
			who["X-Tenant"] = *row.DeciderTenant
		}
		if row.SubmitterTenant != nil || row.DeciderTenant != nil {
			ts.reg.inTenant("w1", new("acme"))
		}
		// Delivery is fenced to the browser the command came from.
		browser := &silentApprovalBrowser{}
		if _, err := ts.hub.RegisterBrowser(context.Background(), "w1", browser, "admin", false); err != nil {
			t.Fatal(err)
		}
		if ok, reason := ts.hub.TryAcquireWsHijack(context.Background(), "w1", browser); !ok {
			t.Fatal(reason)
		}
		generation, _ := ts.hub.BrowserInputFence("w1", browser)
		ts.hub.Approvals.Add(&hub.ApprovalRequest{
			ID: "r1", WorkerID: "w1", SubmitterID: row.Submitter, SubmitterTenantID: row.SubmitterTenant, Command: "ls", Status: hub.ApprovalPending,
			ExpiresAt: ts.srv.clock.Wall() + 60, OriginBrowser: browser, OriginGeneration: generation,
		})
		rec := ts.do("POST", "/api/approvals/r1/"+row.Decision, "", who)
		if rec.Code != row.HTTPStatus || !reflect.DeepEqual(decode(t, rec.Body.Bytes()), row.Body) {
			t.Errorf("%s of %s's by %s: %d %s", row.Decision, row.Submitter, row.Decider, rec.Code, rec.Body.String())
		}
		if status := string(ts.hub.Approvals.Get("r1").Status); status != row.StatusAfter {
			t.Errorf("%s of %s's by %s: left %s, want %s", row.Decision, row.Submitter, row.Decider, status, row.StatusAfter)
		}
	}
}
