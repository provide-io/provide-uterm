//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"strings"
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
// not a sweep has come by, and the browser is no longer waiting.
func TestLateApprovalDoesNotRunTheCommand(t *testing.T) {
	for _, approve := range []bool{true, false} {
		for _, late := range []float64{0, 1} { // the last moment is already too late
			h, clock, worker, b, reqID := parkedCommand(t)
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
			if h.IsBrowserParked(b) {
				t.Errorf("approve=%v at +%v: the browser is still parked", approve, late)
			}
		}
	}
}

// A browser whose request nobody answered can type again, and is told so. What
// it typed while waiting is not sent.
func TestExpiredApprovalReleasesTheBrowser(t *testing.T) {
	h, clock, worker, b, reqID := parkedCommand(t)
	h.TryHoldBrowserInput(b, "typed while waiting\n")
	clock.SetWall(5000 + 60 + 1)
	h.Approvals.CleanupExpired()
	if h.IsBrowserParked(b) {
		t.Error("the browser is still parked")
	}
	if held, _ := h.TryHoldBrowserInput(b, "next\n"); held {
		t.Error("input is still held")
	}
	if got := worker.payloads(); len(got) != 0 {
		t.Errorf("the worker got %q", got)
	}
	outcomes := 0
	for _, payload := range b.payloads() {
		if !strings.HasPrefix(payload, controlPrefix) {
			continue
		}
		if frame := decodeOneControl(t, payload); frame["type"] == "approval_resolved" {
			outcomes++
			if frame["outcome"] != "timeout" || frame["detail"] != "expired" || frame["request_id"] != reqID {
				t.Errorf("told %v", frame)
			}
		}
	}
	h.Approvals.CleanupExpired()
	if outcomes != 1 {
		t.Errorf("told %d times", outcomes)
	}
}
