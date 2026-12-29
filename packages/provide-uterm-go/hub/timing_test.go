//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"testing"
	"testing/synctest"
	"time"
)

// Exercise both sides of the deadline using the hub's production clock.
// A heartbeat moves the expiry, so the original deadline must do nothing.
func TestHeartbeatDefersLeaseExpiry(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h := NewTermHub(TermHubConfig{Logger: discardLogger()})
		worker := &fakeWorkerWS{}
		registerWorkerState(h, "w", worker)
		if ok, reason, err := h.TryAcquireRestHijack(t.Context(), "w", "operator", 60, "lease", h.clock.Monotonic(), nil); !ok || err != nil {
			t.Fatalf("acquire: %s, %v", reason, err)
		}
		synctest.Sleep(45 * time.Second)
		expiry := h.ExtendHijackLease("w", "lease", "operator", 60, h.clock.Monotonic())
		if expiry == nil {
			t.Fatal("heartbeat rejected")
		}
		mustEqual(t, *expiry, 105.0, "renewed expiry in monotonic seconds")
		check := func(want bool) {
			t.Helper()
			if expired, err := h.CleanupExpiredHijack(t.Context(), "w"); err != nil || expired != want {
				t.Fatalf("at %v: cleanup = %v, %v, want %v", h.clock.Monotonic(), expired, err, want)
			}
		}
		synctest.Sleep(15 * time.Second)
		check(false)
		synctest.Sleep(45*time.Second - time.Nanosecond)
		check(false)
		mustTrue(t, h.CheckHijackValid("w", "lease"), "renewed lease valid before deadline")
		synctest.Sleep(time.Nanosecond)
		check(true)
		mustFalse(t, h.CheckStillHijacked("w"), "no lease at deadline")
		check(false)
		frames := worker.payloads()
		if len(frames) != 2 || decodeOneControl(t, frames[0])["action"] != "pause" || decodeOneControl(t, frames[1])["action"] != "resume" {
			t.Fatalf("want one pause and one resume, got %q", frames)
		}
	})
}

func TestApprovalDeadlineOnHubClock(t *testing.T) {
	for _, test := range []struct {
		name    string
		elapsed time.Duration
		allowed bool
	}{
		// Wall timestamps are float64 Unix seconds. Use a millisecond for the
		// last successful decision so it cannot round up to the deadline.
		{"before", 10*time.Second - time.Millisecond, true},
		{"at", 10 * time.Second, false},
	} {
		t.Run(test.name, func(t *testing.T) {
			synctest.Test(t, func(t *testing.T) {
				h := NewTermHub(TermHubConfig{Logger: discardLogger()})
				worker := &fakeWorkerWS{}
				registerWorkerState(h, "w", worker)
				browser := newBrowserWS("b")
				registerActiveBrowser(t, h, "w", browser, "admin")
				id, err := h.ParkBrowserForApproval(t.Context(), "w", browser, "echo hello\n", PolicyDecision{Action: "hold", TimeoutS: 10})
				if err != nil {
					t.Fatal(err)
				}
				synctest.Sleep(test.elapsed)
				ok, err := h.ResolveApproval(t.Context(), id, true, nil, nil)
				if err != nil || ok != test.allowed {
					t.Fatalf("decision = %v, %v, want %v", ok, err, test.allowed)
				}
				mustFalse(t, h.IsBrowserParked(browser), "browser released after decision")
				wantStatus, wantFrames := ApprovalTimeout, 0
				if test.allowed {
					wantStatus, wantFrames = ApprovalApproved, 1
				}
				if got := h.Approvals.Get(id).Status; got != wantStatus {
					t.Errorf("status = %v, want %v", got, wantStatus)
				}
				mustEqual(t, len(worker.payloads()), wantFrames, "commands delivered")
			})
		})
	}
}
