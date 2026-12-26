//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import "testing"

func isOver(over <-chan struct{}) bool {
	select {
	case <-over:
		return true
	default:
		return false
	}
}

// A session that ends closes its console and tells whoever waits for it; the state
// stays, and the next session under the id is another one.
func TestASessionThatEndsLeavesNoConsole(t *testing.T) {
	r := NewWorkerRegistry()
	first, second, late := &closeTrackingGraphical{}, &closeTrackingGraphical{}, &closeTrackingGraphical{}
	over, stop := r.UntilSessionEnds("w")
	other, stopOther := r.UntilSessionEnds("w")
	elsewhere, stopElsewhere := r.UntilSessionEnds("x")
	defer stopElsewhere()
	if r.Console("w") != nil || !r.AttachConsole("w", first, over) || r.Console("w") != first {
		t.Fatal("the first one is not attached")
	}
	if !r.AttachConsole("w", second, over) || first.closed != 1 || r.Console("w") != second {
		t.Fatal("the second one did not take its place")
	}
	stopOther()
	r.EndSession("w")
	r.EndSession("w") // which is told once
	if second.closed != 1 || r.Console("w") != nil || r.Get("w") == nil {
		t.Errorf("closed %d times, state %v", second.closed, r.Get("w"))
	}
	if !isOver(over) || isOver(other) || isOver(elsewhere) {
		t.Errorf("told: %v, no longer waiting %v, of another session %v", isOver(over), isOver(other), isOver(elsewhere))
	}
	if r.AttachConsole("w", late, over) || late.closed != 1 || r.Console("w") != nil {
		t.Error("the session that is over got a console")
	}
	stop()
	if len(r.ends) != 1 {
		t.Errorf("%d sessions are waited for", len(r.ends))
	}
	r.EndSession("nobody's")
}

// Who watches a session and not its worker gets the events of the next one too.
func TestAWatchOfASessionOutlivesItsWorker(t *testing.T) {
	b := NewEventBus(EventBusOptions{})
	ofWorker, stop, err := b.Watch("w", nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer stop()
	ofSession, stopSession, err := b.WatchSession("w", nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	b.CloseWorker("w")
	b.Enqueue("w", map[string]any{"type": "term"})
	if ofWorker.Pending() != 1 || ofWorker.Take() != nil {
		t.Error("who watches the worker is not told of its end alone")
	}
	if ofSession.Pending() != 1 || ofSession.Take()["type"] != "term" {
		t.Error("who watches the session did not get the event")
	}
	stopSession()
	if left := b.SubscriberCount("w"); left != 0 {
		t.Errorf("%d are left", left)
	}
}

// Whoever watches over the sessions is told of each that is made and each that changes,
// one that ends included.
func TestWhoeverWatchesIsToldOfTheSessions(t *testing.T) {
	r := NewWorkerRegistry()
	told := ""
	r.OnSessionCreated = func(id string) { told += id + " made, " }
	r.OnSessionChanged = func(id string) { told += id + " changed, " }
	r.SessionCreated("s")
	r.SessionChanged("s")
	r.EndSession("s")
	if told != "s made, s changed, s changed, " {
		t.Errorf("%q", told)
	}
}
