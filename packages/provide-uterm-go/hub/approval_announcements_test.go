//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"math"
	"reflect"
	"strings"
	"testing"
)

// approvalFrames is what b was told about approvals, a line for each frame.
func approvalFrames(t *testing.T, b *hookBrowser) []string {
	t.Helper()
	lines := []string{}
	for _, payload := range b.payloads() {
		if !strings.HasPrefix(payload, controlPrefix) {
			continue
		}
		frame := decodeOneControl(t, payload)
		switch frame["type"] {
		case "approval_pending":
			lines = append(lines, str(frame["request_id"])+" waits: "+str(frame["command"]))
		case "approval_resolved":
			lines = append(lines, str(frame["request_id"])+" "+str(frame["outcome"])+": "+str(frame["detail"]))
		}
	}
	return lines
}

// fanoutHub has the sessions w1 and w2, each with the browser of one who decides
// and an admin who does not, and a held fan-out to both.
func fanoutHub(t *testing.T) (h *TermHub, clock *ManualClock, deciders, others []*hookBrowser, held *ApprovalRequest) {
	t.Helper()
	h, clock = newTestHub(t, nil)
	may := map[BrowserConn]bool{}
	h.MayDecide = func(ws BrowserConn, _ *ApprovalRequest) bool { return may[ws] }
	for _, workerID := range []string{"w1", "w2"} {
		registerWorkerState(h, workerID, &fakeWorkerWS{})
		decider, other := newHookBrowser(workerID+"-decider"), newHookBrowser(workerID+"-other")
		may[decider] = true
		for _, browser := range []*hookBrowser{decider, other} {
			if _, err := h.RegisterBrowser(bg(), workerID, browser, "admin", false); err != nil {
				t.Fatal(err)
			}
		}
		deciders, others = append(deciders, decider), append(others, other)
	}
	held = &ApprovalRequest{
		ID: "r1", WorkerID: "group:g1", WorkerIDs: []string{"w1", "gone", "w2"}, IsFanout: true,
		Command: "ls --password=hunter2\n", Status: ApprovalPending, ExpiresAt: clock.Wall() + 60, // pragma: allowlist secret
	}
	return h, clock, deciders, others, held
}

func resolvedEvents(t *testing.T, h *TermHub, workerID string) []any {
	t.Helper()
	found := []any{}
	for _, event := range h.GetRecentEvents(bg(), workerID, 10) {
		if event["type"] == "approval_resolved" {
			found = append(found, event["data"])
		}
	}
	return found
}

func TestAHeldFanoutIsAnnouncedToWhoDecides(t *testing.T) {
	h, clock, deciders, others, held := fanoutHub(t)
	if !h.Approvals.Add(held) {
		t.Fatal("not added")
	}
	h.AnnounceFanoutHold(bg(), held)
	h.AnnounceFanoutOutcome(bg(), held, "approved", "")
	clock.SetWall(clock.Wall() + 61)
	h.Approvals.CleanupExpired()
	for i, workerID := range []string{"w1", "w2"} {
		want := []string{"r1 waits: ls --password=hunter2\n", "r1 approved: ", "r1 timeout: expired"} // pragma: allowlist secret
		if got := approvalFrames(t, deciders[i]); !reflect.DeepEqual(got, want) {
			t.Errorf("%s: who decides was told %q", workerID, got)
		}
		if got := approvalFrames(t, others[i]); len(got) != 0 {
			t.Errorf("%s: the other was told %q", workerID, got)
		}
		events := []any{
			map[string]any{"request_id": "r1", "outcome": "approved", "detail": nil},
			map[string]any{"request_id": "r1", "outcome": "timeout", "detail": "expired"},
		}
		if got := resolvedEvents(t, h, workerID); !reflect.DeepEqual(got, events) {
			t.Errorf("%s: events %v", workerID, got)
		}
	}
}

// Whoever is still connecting is shown what waits when that is done.
func TestAConnectingBrowserIsShownWhatWaitsOnce(t *testing.T) {
	h, _, deciders, others, held := fanoutHub(t)
	h.startupPendingBrowsers[deciders[0]] = true
	h.Approvals.Add(held)
	h.AnnounceFanoutHold(bg(), held)
	if got := approvalFrames(t, deciders[0]); len(got) != 0 {
		t.Fatalf("told %q while it connects", got)
	}
	second := *held
	second.ID, second.WorkerID, second.WorkerIDs = "r2", "w1", nil
	third := second
	third.ID = "r3"
	elsewhere := second
	elsewhere.ID, elsewhere.WorkerID = "r4", "w2"
	broken := second
	broken.ID, broken.ExpiresAt = "r5", math.Inf(1)
	for _, request := range []*ApprovalRequest{&second, &third, &elsewhere, &broken} {
		h.Approvals.Add(request)
	}
	// The second is decided while the first is sent.
	deciders[0].onSend = func(string) error {
		h.Approvals.ClaimRevision("r2", h.Approvals.Get("r2").Revision, ApprovalRejected)
		return nil
	}
	for _, browser := range []*hookBrowser{deciders[0], others[0]} {
		h.ShowPendingApprovals(bg(), "w1", browser, "admin")
	}
	h.ShowPendingApprovals(bg(), "w1", deciders[0], "viewer")
	h.ShowPendingApprovals(bg(), "w3", deciders[0], "admin")
	want := []string{"r1 waits: " + held.Command, "r3 waits: " + held.Command}
	if got := approvalFrames(t, deciders[0]); !reflect.DeepEqual(got, want) {
		t.Errorf("shown %q", got)
	}
	if got := approvalFrames(t, others[0]); len(got) != 0 {
		t.Errorf("the other was shown %q", got)
	}
	if err := h.announceHold(bg(), &broken); err == nil {
		t.Error("a request without an end was announced")
	}
}
