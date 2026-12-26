//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"errors"
	"strings"
	"testing"
)

// holdsWS gives the hijack of w to a browser that has a resume token, and returns it.
func holdsWS(t *testing.T, h *TermHub) (*fakeBrowserWS, string) {
	t.Helper()
	browser := newBrowserWS("holder")
	state, err := h.Conn.RegisterBrowser(bg(), "w", browser, "admin", false)
	if err != nil {
		t.Fatal(err)
	}
	if ok, why := h.AcquireWsHijackAndPause(bg(), "w", browser); !ok {
		t.Fatal(why)
	}
	return browser, state["resume_token"].(string)
}

func resumableHub(t *testing.T) (*TermHub, *ManualClock, *InMemoryResumeStore) {
	t.Helper()
	store := NewInMemoryResumeStore(NewManualClock(0), nil)
	h, clock := newTestHub(t, func(c *TermHubConfig) { c.ResumeStore = store })
	if _, err := h.Conn.RegisterWorker(bg(), "w", &fakeWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	return h, clock, store
}

// A worker that connects under a lease is told of it before it is the one: until then
// nobody ends the lease, or it would hear of the end first.
func TestAWorkerIsToldToPauseBeforeItStands(t *testing.T) {
	h, _, _ := resumableHub(t)
	browser, _ := holdsWS(t, h)
	released := make(chan bool)
	newcomer := &hookWorker{fakeWorkerWS: &fakeWorkerWS{}}
	newcomer.onSend = func() error {
		if h.IsActiveWorker(bg(), "w", newcomer) {
			t.Error("it stands before it was told")
		}
		newcomer.onSend = nil
		ctx, waits := WithReservationWaitBarrier(bg())
		go func() {
			ok, _, _ := h.ReleaseWsHijack(ctx, "w", browser)
			released <- ok
		}()
		<-waits
		return nil
	}
	if ended, err := h.Conn.RegisterWorker(bg(), "w", newcomer); ended || err != nil {
		t.Errorf("%v, %v", ended, err)
	}
	if !<-released {
		t.Error("not released")
	}
	told := newcomer.payloads()
	if len(told) != 2 || !strings.Contains(told[0], `"action":"pause"`) || !strings.Contains(told[1], `"action":"resume"`) {
		t.Errorf("%q", told)
	}
}

func TestAWorkerThatCannotBeToldStandsAllTheSame(t *testing.T) {
	h, _, _ := resumableHub(t)
	holdsWS(t, h)
	newcomer := &fakeWorkerWS{failSend: errors.New("gone")}
	if _, err := h.Conn.RegisterWorker(bg(), "w", newcomer); err != nil || !h.IsActiveWorker(bg(), "w", newcomer) {
		t.Errorf("%v", err)
	}
	mustTrue(t, h.CheckStillHijacked("w"), "the lease lives on")
}

// A lease that is taken in the very moment in which a worker takes the place of another
// holds for the one that is there afterwards.
func TestALeaseHoldsForTheWorkerThatIsThereAfterwards(t *testing.T) {
	takes := map[string]func(*TermHub, *ManualClock) bool{
		"rest": func(h *TermHub, clock *ManualClock) bool {
			ok, _, _ := h.TryAcquireRestHijack(bg(), "w", "me", 60, "hj", clock.Monotonic(), nil)
			return ok
		},
		"browser": func(h *TermHub, _ *ManualClock) bool {
			ok, _ := h.AcquireWsHijackAndPause(bg(), "w", newBrowserWS("b"))
			return ok
		},
	}
	for name, take := range takes {
		h, clock := newTestHub(t, nil)
		first, second := &hookWorker{fakeWorkerWS: &fakeWorkerWS{}}, &fakeWorkerWS{}
		registered := make(chan error)
		first.onSend = func() error {
			ctx, waits := WithReservationWaitBarrier(bg())
			go func() {
				_, err := h.Conn.RegisterWorker(ctx, "w", second)
				registered <- err
			}()
			<-waits
			return nil
		}
		if _, err := h.Conn.RegisterWorker(bg(), "w", first); err != nil {
			t.Fatal(err)
		}
		if !take(h, clock) {
			t.Errorf("%s: no lease", name)
		}
		if err := <-registered; err != nil || !h.IsActiveWorker(bg(), "w", second) || !h.CheckStillHijacked("w") {
			t.Errorf("%s: %v", name, err)
		}
		if told := second.payloads(); len(told) != 1 || !strings.Contains(told[0], `"action":"pause"`) {
			t.Errorf("%s: the second is told %q", name, told)
		}
	}
}

// A lease of a browser that ran out ends with the next worker, and the browser's token
// does not bring it back.
func TestAnExpiredLeaseEndsWithTheNextWorker(t *testing.T) {
	h, clock, store := resumableHub(t)
	_, token := holdsWS(t, h)
	clock.SetMonotonic(clock.Monotonic() + 3600)
	newcomer := &fakeWorkerWS{}
	if ended, err := h.Conn.RegisterWorker(bg(), "w", newcomer); !ended || err != nil {
		t.Errorf("%v, %v", ended, err)
	}
	if session, _ := store.Get(bg(), token); session == nil || session.WasHijackOwner {
		t.Errorf("%+v", session)
	}
	if told := newcomer.payloads(); len(told) != 0 {
		t.Errorf("%q", told)
	}
}

// Nothing is ever sent into a tunnel for a lease, not even when it comes to nothing.
func TestATunnelIsNotToldOfALease(t *testing.T) {
	h, clock := newTestHub(t, nil)
	tunnel := &fakeTunnelWS{}
	registerWorkerState(h, "w", tunnel).IsTunnelWorker = true
	if ok, _, err := h.TryAcquireRestHijack(cancelledCtx(), "w", "op", 60, "hj", clock.Monotonic(), nil); ok || err == nil {
		t.Errorf("%v, %v", ok, err)
	}
	if ok, why, err := h.TryAcquireRestHijack(bg(), "w", "op", 60, "hj", clock.Monotonic(), nil); !ok || err != nil {
		t.Errorf("%s, %v", why, err)
	}
	if released, resumed, err := h.ReleaseRestHijackAndResume(bg(), "w", "hj"); !released || !resumed || err != nil {
		t.Errorf("%v, %v, %v", released, resumed, err)
	}
	if ok, why := h.AcquireWsHijackAndPause(bg(), "w", newBrowserWS("b")); !ok {
		t.Error(why)
	}
	if len(tunnel.texts)+len(tunnel.inputs)+len(tunnel.httpControl) != 0 {
		t.Errorf("%+v", tunnel)
	}
}
