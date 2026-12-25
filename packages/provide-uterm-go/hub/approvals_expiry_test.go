//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"testing"
)

// parkedCommand parks an owning browser on "rm -rf /" for 60 seconds.
func parkedCommand(t *testing.T) (*TermHub, *ManualClock, *fakeWorkerWS, *fakeBrowserWS, string) {
	t.Helper()
	h, clock := newTestHub(t, nil)
	worker := &fakeWorkerWS{}
	registerWorkerState(h, "w", worker)
	b := newBrowserWS("b1")
	registerActiveBrowser(t, h, "w", b, "admin")
	reqID, err := h.ParkBrowserForApproval(bg(), "w", b, "rm -rf /\n", PolicyDecision{Action: "hold", TimeoutS: 60})
	if err != nil {
		t.Fatal(err)
	}
	return h, clock, worker, b, reqID
}

// The time limit is the approver's: a decision after it runs nothing, whether or
// not a sweep has come by.
func TestLateApprovalDoesNotRunTheCommand(t *testing.T) {
	for _, approve := range []bool{true, false} {
		for _, late := range []float64{0, 1} { // the last moment is already too late
			h, clock, worker, _, reqID := parkedCommand(t)
			clock.SetWall(5000 + 60 + late)
			if resolved, err := h.ResolveApproval(bg(), reqID, approve, nil, nil); resolved || err != nil {
				t.Errorf("approve=%v at +%v: resolved = %v, %v", approve, late, resolved, err)
			}
			if got := worker.payloads(); len(got) != 0 {
				t.Errorf("approve=%v at +%v: the worker got %q", approve, late, got)
			}
			if status := h.Approvals.Get(reqID).Status; status != ApprovalTimeout {
				t.Errorf("approve=%v at +%v: status %q, want timeout", approve, late, status)
			}
		}
	}
}
