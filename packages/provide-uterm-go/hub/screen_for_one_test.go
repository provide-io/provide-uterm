//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"slices"
	"testing"
)

// shownTo is what a browser was sent since it was last asked: screens, and output.
func shownTo(t *testing.T, ws *fakeBrowserWS) (shown []string) {
	t.Helper()
	for _, payload := range ws.payloads() {
		if text := decodeTerminalData(t, payload); text != "" {
			shown = append(shown, text)
			continue
		}
		frame := decodeOneControl(t, payload)
		if _, named := frame["req_id"]; named {
			t.Errorf("a browser was sent %v", frame)
		}
		if frame["type"] == snapshotFrameType {
			shown = append(shown, str(frame["screen"]))
		}
	}
	return shown
}

func waits(t *testing.T, h *TermHub, ws BrowserConn) {
	t.Helper()
	if err := h.RequestScreenFor(t.Context(), "w1", ws); err != nil {
		t.Fatal(err)
	}
}

func answers(t *testing.T, h *TermHub, worker WorkerWS, screen string) {
	t.Helper()
	if err := h.ShowThoseWhoWait(t.Context(), "w1", worker, map[string]any{"type": "snapshot", "screen": screen}); err != nil {
		t.Fatal(err)
	}
}

func TestABrowserThatIsBeingGreetedHasTheAnswerHeldForIt(t *testing.T) {
	h, _ := newTestHub(t, nil)
	worker := &fakeWorkerWS{}
	registerWorkerState(h, "w1", worker)
	other, browser := newBrowserWS("other"), newBrowserWS("browser")
	for _, ws := range []*fakeBrowserWS{other, browser} {
		if _, err := h.RegisterBrowser(t.Context(), "w1", ws, "viewer", true); err != nil {
			t.Fatal(err)
		}
	}
	waits(t, h, browser)
	_ = h.Broadcast(t.Context(), "w1", map[string]any{"type": "term", "data": "before"})
	answers(t, h, worker, "with before")
	_ = h.Broadcast(t.Context(), "w1", map[string]any{"type": "term", "data": "after"})
	if got := shownTo(t, browser); got != nil {
		t.Errorf("while it is greeted: %q", got)
	}
	for ws, want := range map[*fakeBrowserWS][]string{browser: {"with before", "after"}, other: {"before", "after"}} {
		if err := h.ActivateBrowserBroadcasts(t.Context(), "w1", ws); err != nil {
			t.Fatal(err)
		}
		if got := shownTo(t, ws); !slices.Equal(got, want) {
			t.Errorf("%s is shown %q, want %q", ws.name, got, want)
		}
	}
}

func TestNobodyIsAskedWhereNobodyAnswers(t *testing.T) {
	h, _ := newTestHub(t, nil)
	browser := newBrowserWS("browser")
	waits(t, h, browser) // no such session
	worker := &fakeWorkerWS{}
	answers(t, h, worker, "of nobody")
	st := registerWorkerState(h, "w1", nil)
	st.Browsers[browser] = "viewer"
	waits(t, h, browser) // no worker
	st.WorkerWS, st.IsTunnelWorker = worker, true
	waits(t, h, browser) // a tunnel
	st.IsTunnelWorker = false
	waits(t, h, newBrowserWS("a stranger"))
	if len(worker.payloads()) != 0 || st.AwaitingScreen != nil || st.ScreenAskedAt != nil {
		t.Errorf("asked %q for %v", worker.payloads(), st.AwaitingScreen)
	}
}

func TestWhoeverLeftIsNotKeptForAWorkerThatNeverAnswers(t *testing.T) {
	h, _ := newTestHub(t, nil)
	st := registerWorkerState(h, "w1", &fakeWorkerWS{})
	last := newBrowserWS("last")
	for _, ws := range []*fakeBrowserWS{newBrowserWS("a"), newBrowserWS("b"), last} {
		clear(st.Browsers)
		st.Browsers[ws] = "viewer"
		waits(t, h, ws)
	}
	if len(st.AwaitingScreen) != 1 || !st.AwaitingScreen[last] {
		t.Errorf("%v wait", st.AwaitingScreen)
	}
}

func TestWhatTheFirstWorkerStillAnswersIsNotOfThisSession(t *testing.T) {
	h, _ := newTestHub(t, nil)
	st := registerWorkerState(h, "w1", &fakeWorkerWS{})
	browser := newBrowserWS("browser")
	st.Browsers[browser] = "viewer"
	waits(t, h, browser)
	answers(t, h, &fakeWorkerWS{}, "of another")
	if got := shownTo(t, browser); got != nil {
		t.Errorf("shown %q", got)
	}
	answers(t, h, st.WorkerWS, "its own")
	if got := shownTo(t, browser); !slices.Equal(got, []string{"its own"}) {
		t.Errorf("shown %q", got)
	}
}

// TestWhatIsToldByTheID: any other id is one of a question for everybody.
func TestWhatIsToldByTheID(t *testing.T) {
	for id, want := range map[any]bool{"join:": true, "join:x": true, "x-join:": false, "": false, nil: false, 1: false} {
		if got := IsForThoseWhoWait(id); got != want {
			t.Errorf("%v: %t", id, got)
		}
	}
}
