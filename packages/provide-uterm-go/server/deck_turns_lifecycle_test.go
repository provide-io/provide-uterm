//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"log/slog"
	"testing"
	"testing/synctest"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

func joinTurnTab(t *testing.T, ts *testServer, id, name string) *browserConn {
	t.Helper()
	tab := &browserConn{}
	if _, err := ts.hub.RegisterBrowser(t.Context(), id, tab, "admin", false); err != nil {
		t.Fatal(err)
	}
	store := ts.srv.deck().GetPresenceStore(id)
	if _, present := store.Get(name); !present {
		store.Add(name, name, "", "admin", name)
	}
	ts.srv.joinDeck(id, tab, name, &serverconfig.SessionDefinition{
		Presence: true, AutoTransferIdleS: 30, KeystrokeQueue: deckmux.QueueModeReplay,
	})
	return tab
}

func TestDeckHolderCannotQueueFromAnotherTab(t *testing.T) {
	const id = "holder"
	ts := newTestServer(t, nil)
	s := ts.srv
	clock := hub.NewManualClock(100)
	s.clock = clock
	owner, sibling := joinTurnTab(t, ts, id, "/a"), joinTurnTab(t, ts, id, "/a")
	waiter := joinTurnTab(t, ts, id, "/b")
	r := s.turns.sessions[id]
	r.advance(s, id, owner, map[string]any{"type": deckmux.MsgControlRequest}, true)
	queue := func(tab *browserConn) []deckNotice {
		return r.advance(s, id, tab, map[string]any{"type": deckmux.MsgQueuedInput, "keys": "draft"}, true)
	}
	if got := queue(sibling); len(got) != 0 || len(r.line) != 0 || r.transfer.GetQueueDisplay(sibling.DeckMuxAnonID()) != "" {
		t.Fatal("the holder's other tab entered the waiting line or buffered text")
	}
	if got := queue(waiter); len(got) != 1 || got[0].to != waiter || got[0].frame["queued_keys"] != "draft" {
		t.Fatal("the waiting tab did not get its private preview")
	}

	// The last eligible waiter loses the right to take a turn before the idle sweep.
	ts.hub.SetBrowserRole(t.Context(), id, waiter, "viewer")
	clock.SetMonotonic(30)
	if got := r.advance(s, id, nil, nil, false); len(got) != 0 {
		t.Fatal("announced a transfer without an eligible waiter")
	}
	if len(r.line) != 0 || r.transfer.GetQueueDisplay(waiter.DeckMuxAnonID()) != "" {
		t.Fatal("demoted waiter kept a place or text in the queue")
	}
	if held, ok := r.store.GetOwner(); !ok || held.UserID != "/a" {
		t.Fatal("idle holder lost the turn with nobody waiting")
	}
}

func TestDeckIdleTransferSkipsEndedVisit(t *testing.T) {
	const id = "handover"
	ts := newTestServer(t, nil)
	s := ts.srv
	clock := hub.NewManualClock(100)
	s.clock = clock
	owner := joinTurnTab(t, ts, id, "/a")
	waiter := joinTurnTab(t, ts, id, "/b")
	observer := joinTurnTab(t, ts, id, "/c")
	r := s.turns.sessions[id]
	r.advance(s, id, owner, map[string]any{"type": deckmux.MsgControlRequest}, true)
	r.advance(s, id, waiter, map[string]any{"type": deckmux.MsgQueuedInput, "keys": "hello\r"}, true)

	// The visit ended but the disconnect handler has yet to remove this tab.
	observer.visit = &withdrawal.Visit{}
	observer.visit.Finish(withdrawal.AccessChanged)
	clock.SetMonotonic(30)
	synctest.Test(t, func(t *testing.T) {
		pace := newSessionPace()
		var public, private, ended []string
		listen := func(tab *browserConn, frames *[]string) {
			tab.outbox = newBrowserOutbox(outboxPeer{write: func(_ context.Context, text string) error {
				*frames = append(*frames, text)
				return nil
			}}, pace, outboxIdleLimit)
			t.Cleanup(tab.outbox.stop)
		}
		listen(owner, &public)
		listen(waiter, &private)
		listen(observer, &ended)
		s.deckTurn(id, nil, nil)
		synctest.Wait()
		if len(ended) != 0 {
			t.Fatal("a transfer reached the ended visit")
		}
		check := func(frames []string, keys string) {
			t.Helper()
			want, err := encodeControlMap(deckmux.MakeControlTransfer("/a", "/b", deckmux.ReasonAutoIdle, keys))
			if err != nil {
				t.Fatal(err)
			}
			if len(frames) != 1 || frames[0] != want {
				t.Fatalf("got %q, want one transfer %q", frames, want)
			}
		}
		check(public, "")
		check(private, "hello\r")
	})
}

type failingDeckLeave struct {
	leaves []map[string]any
}

func (b *failingDeckLeave) Broadcast(_ string, msg map[string]any) error {
	if msg["type"] == deckmux.MsgPresenceLeave {
		b.leaves = append(b.leaves, msg)
		return errors.New("presence leave broadcast failed")
	}
	return nil
}

func TestDeckDisconnectClearsWaitingTabsDespiteLeaveFailure(t *testing.T) {
	const id = "disconnect"
	sink := newMsgSink()
	ts := newTestServer(t, func(_ *serverconfig.UtermServerConfig, deps *Deps) { deps.Logger = slog.New(sink) })
	s := ts.srv
	broadcast := &failingDeckLeave{}
	s.deckOnce.Do(func() { s.deckPresence = deckmux.NewDeckMuxPresence(broadcast) })
	def := s.deckOptions(id)
	join := func(name string) *browserConn {
		t.Helper()
		tab := &browserConn{}
		if _, err := ts.hub.RegisterBrowser(t.Context(), id, tab, "admin", false); err != nil {
			t.Fatal(err)
		}
		if _, err := s.deck().OnBrowserConnect(id, tab, "admin", deckPrincipalT{subject: name}); err != nil {
			t.Fatal(err)
		}
		s.joinDeck(id, tab, "/"+name, def)
		return tab
	}
	owner, first, second := join("a"), join("b"), join("b")
	r := s.turns.sessions[id]
	r.advance(s, id, owner, map[string]any{"type": deckmux.MsgControlRequest}, true)
	queue := func(tab *browserConn, text string) {
		t.Helper()
		got := r.advance(s, id, tab, map[string]any{"type": deckmux.MsgQueuedInput, "keys": text}, true)
		if len(got) != 1 || got[0].to != tab || got[0].frame["queued_keys"] != text {
			t.Fatal("missing preview for waiting tab")
		}
	}
	queue(first, "one")
	queue(second, "two")

	s.deckOnDisconnect(id, first)
	if _, present := r.store.Get("/b"); !present || len(broadcast.leaves) != 0 || sink.seen("deckmux_disconnect_failed") {
		t.Fatal("closing the first tab announced the whole user's departure")
	}
	if len(r.line) != 1 || r.line[0] != second || r.transfer.GetQueueDisplay(first.DeckMuxAnonID()) != "" ||
		r.transfer.GetQueueDisplay(second.DeckMuxAnonID()) != "two" {
		t.Fatal("closing the first tab should discard only that tab's place and text")
	}

	s.deckOnDisconnect(id, second)
	if len(broadcast.leaves) != 1 || broadcast.leaves[0]["user_id"] != "/b" || !sink.seen("deckmux_disconnect_failed") {
		t.Fatal("expected one failed and logged leave for the last tab")
	}
	if _, present := r.store.Get("/b"); present || len(r.line) != 0 || r.transfer.GetQueueDisplay(second.DeckMuxAnonID()) != "" {
		t.Fatal("failed broadcast left stale presence or queued input")
	}
	if held, ok := r.store.GetOwner(); !ok || held.UserID != "/a" {
		t.Fatal("the departure disturbed the holder")
	}
	s.deckOnDisconnect(id, second)
	if len(broadcast.leaves) != 1 || sink.seen("deckmux_disconnect_failed") {
		t.Fatal("duplicate disconnect announced a second leave")
	}
}
