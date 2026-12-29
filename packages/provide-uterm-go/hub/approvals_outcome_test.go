//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"reflect"
	"testing"
)

// failingWorker takes so many messages, and fails after them.
type failingWorker struct{ takes int }

func (w *failingWorker) SendText(context.Context, string) error {
	if w.takes--; w.takes < 0 {
		return errors.New("gone")
	}
	return nil
}

// decidedGate decides the same about everything.
type decidedGate PolicyDecision

func (g decidedGate) InterceptInput(context.Context, string, PolicyContext) (PolicyDecision, error) {
	return PolicyDecision(g), nil
}

// The browsers and the events of a session say what became of a held command, and
// why. The words are Python's.
func TestTheOutcomeOfAHeldCommandIsToldAndKept(t *testing.T) {
	allow, hold := AllowDecision(), PolicyDecision{Action: "hold", TimeoutS: 60}
	for name, row := range map[string]struct {
		approve bool
		worker  WorkerWS
		typed   string // meanwhile
		then    PolicyDecision
		before  func(*TermHub, BrowserConn)
		outcome string
		detail  any
	}{
		"rejected":                {worker: &fakeWorkerWS{}, outcome: "rejected"},
		"approved":                {approve: true, worker: &fakeWorkerWS{}, outcome: "approved"},
		"approved, then typed":    {approve: true, worker: &fakeWorkerWS{}, typed: "id\n", then: allow, outcome: "approved"},
		"the rest is held":        {approve: true, worker: &fakeWorkerWS{}, typed: "id\n", then: hold, outcome: "approved", detail: "replay_pending"},
		"the rest is refused":     {approve: true, worker: &fakeWorkerWS{}, typed: "id\n", outcome: "approved", detail: "replay_blocked"},
		"the rest does not go":    {approve: true, worker: &failingWorker{takes: 1}, typed: "id\n", then: allow, outcome: "approved", detail: "replay_failed"},
		"the worker is gone":      {approve: true, worker: &failingWorker{}, outcome: "refused", detail: "no_worker"},
		"nobody may type for him": {approve: true, worker: &fakeWorkerWS{}, before: func(h *TermHub, ws BrowserConn) { _, _, _ = h.ReleaseWsHijack(bg(), "w", ws) }, outcome: "refused", detail: "invalid_owner"},
	} {
		gate := decidedGate(row.then)
		h, _ := newTestHub(t, func(c *TermHubConfig) { c.PolicyGate = gate })
		registerWorkerState(h, "w", row.worker).InputMode = "hijack"
		typist := newHookBrowser("typist")
		registerActiveBrowser(t, h, "w", typist, "admin")
		id, err := h.ParkBrowserForApproval(bg(), "w", typist, "ls\n", hold)
		if err != nil {
			t.Fatal(err)
		}
		if row.typed != "" {
			h.TryHoldBrowserInput(typist, row.typed)
		}
		if row.before != nil {
			row.before(h, typist)
		}
		if resolved, _ := h.ResolveApproval(bg(), id, row.approve, nil, nil); !resolved {
			t.Errorf("%s: not resolved", name)
		}
		events := resolvedEvents(t, h, "w")
		if want := []any{map[string]any{"request_id": id, "outcome": row.outcome, "detail": row.detail}}; !reflect.DeepEqual(events, want) {
			t.Errorf("%s: events %v, want %v", name, events, want)
		}
		frame := findControl(t, typist.payloads(), "approval_resolved")
		if frame["outcome"] != row.outcome || frame["detail"] != row.detail || frame["request_id"] != id {
			t.Errorf("%s: told %v", name, frame)
		}
	}
}
