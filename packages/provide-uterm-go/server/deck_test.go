//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sharedcorpus"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// DeckMux collaborative-presence integration tests.

// TestDeckPresenceSyncOnJoin verifies a joining browser receives a presence_sync.
func TestDeckPresenceSyncOnJoin(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("deck", "admin1", "public")
	ts.reg.defs["deck"].Presence = true

	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	wsBase := "ws" + strings.TrimPrefix(httpSrv.URL, "http")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	bc := dialBrowser(t, ctx, wsBase+"/ws/browser/deck/term", "admin1", "admin")
	defer func() { _ = bc.conn.Close(websocket.StatusNormalClosure, "") }()
	bc.waitFrame(t, "hello", 5*time.Second)
	sync := bc.waitFrame(t, "presence_sync", 5*time.Second)
	users, ok := sync["users"].([]any)
	if !ok || len(users) != 1 {
		t.Fatalf("presence_sync users = %v", sync["users"])
	}
}

// TestDeckPresenceBroadcastSecondBrowser verifies the first browser observes a
// presence_sync (2 users) when a second browser joins.
func TestDeckPresenceBroadcastSecondBrowser(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("deck2", "admin1", "public")
	ts.reg.defs["deck2"].Presence = true

	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	wsBase := "ws" + strings.TrimPrefix(httpSrv.URL, "http")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	b1 := dialBrowser(t, ctx, wsBase+"/ws/browser/deck2/term", "admin1", "admin")
	defer func() { _ = b1.conn.Close(websocket.StatusNormalClosure, "") }()
	b1.waitFrame(t, "hello", 5*time.Second)
	b1.waitFrame(t, "presence_sync", 5*time.Second) // b1's own sync (1 user)

	b2 := dialBrowser(t, ctx, wsBase+"/ws/browser/deck2/term", "op1", "operator")
	defer func() { _ = b2.conn.Close(websocket.StatusNormalClosure, "") }()
	b2.waitFrame(t, "hello", 5*time.Second)

	// b1 receives a broadcast presence_sync now reflecting both users.
	b1.waitFrameWhere(t, "presence_sync", 5*time.Second, func(f map[string]any) bool {
		u, ok := f["users"].([]any)
		return ok && len(u) == 2
	})
}

// TestDeckControlRequestTransfer verifies a control_request yields a
// control_transfer granting control to the requester.
func TestDeckControlRequestTransfer(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("deck3", "admin1", "public")
	ts.reg.defs["deck3"].Presence = true

	httpSrv := httptest.NewServer(ts.srv.Handler())
	defer httpSrv.Close()
	wsBase := "ws" + strings.TrimPrefix(httpSrv.URL, "http")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	bc := dialBrowser(t, ctx, wsBase+"/ws/browser/deck3/term", "admin1", "admin")
	defer func() { _ = bc.conn.Close(websocket.StatusNormalClosure, "") }()
	bc.waitFrame(t, "hello", 5*time.Second)
	bc.waitFrame(t, "presence_sync", 5*time.Second)

	bc.send(t, ctx, map[string]any{"type": "control_request"})
	xfer := bc.waitFrame(t, "control_transfer", 5*time.Second)
	if xfer["to_user_id"] != "/admin1" || xfer["reason"] != "handover" {
		t.Fatalf("control_transfer frame: %v", xfer)
	}
}

func TestDeckSessionSettings(t *testing.T) {
	ts := newTestServer(t, nil)
	ts.srv.MarkReady()
	ts.reg.add("off", "admin1", "public")
	ts.reg.add("on", "admin1", "public")
	def := ts.reg.defs["on"]
	def.Presence, def.AutoTransferIdleS, def.KeystrokeQueue = true, 19, "replay"
	srv := httptest.NewServer(ts.srv.Handler())
	defer srv.Close()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	dial := func(id string) *browserClient {
		return dialBrowser(t, ctx, "ws"+strings.TrimPrefix(srv.URL, "http")+"/ws/browser/"+id+"/term", "admin1", "admin")
	}
	off := dial("off")
	defer func() { _ = off.conn.CloseNow() }()
	if off.waitFrame(t, "hello", 5*time.Second)["presence_enabled"] == true {
		t.Error("presence despite opt-out")
	}
	on := dial("on")
	defer func() { _ = on.conn.CloseNow() }()
	cfg, _ := on.waitFrame(t, "presence_sync", 5*time.Second)["config"].(map[string]any)
	if cfg["auto_transfer_idle_s"] != json.Number("19") || cfg["keystroke_queue"] != "replay" || cfg["keystroke_replay_confirm"] != false {
		t.Errorf("wrong per-session options: %#v", cfg)
	}
}

type hostedDeck struct {
	Idle  int `json:"idle_s"`
	Warn  int `json:"warn_s"`
	Cases []struct{ Queue, Keys, Display, Transfer, Public string }
}

func TestDeckPrivateQueue(t *testing.T) {
	var corpus hostedDeck
	sharedcorpus.Read(t, "deckmux_hosted", &corpus)
	if len(corpus.Cases) != 2 {
		t.Fatal("missing queue modes")
	}
	for _, row := range corpus.Cases {
		t.Run(row.Queue, func(t *testing.T) {
			ts := newTestServer(t, nil)
			ts.srv.MarkReady()
			ts.reg.add("private", "admin1", "public")
			def := ts.reg.defs["private"]
			def.Presence, def.AutoTransferIdleS, def.KeystrokeQueue = true, 0, row.Queue
			srv := httptest.NewServer(ts.srv.Handler())
			defer srv.Close()
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			dial := func(id string) *browserClient {
				c := dialBrowser(t, ctx, "ws"+strings.TrimPrefix(srv.URL, "http")+"/ws/browser/private/term", id, "admin")
				c.waitFrame(t, "presence_sync", 3*time.Second)
				return c
			}
			a, b := dial("a"), dial("b")
			defer func() { _ = a.conn.CloseNow(); _ = b.conn.CloseNow() }()
			b.send(t, ctx, map[string]any{"type": "queued_input", "keys": row.Keys})
			if b.waitFrame(t, "presence_update", 3*time.Second)["queued_keys"] != row.Display {
				t.Error("missing private display")
			}
			b.send(t, ctx, map[string]any{"type": "control_request"})
			if b.waitFrame(t, "control_transfer", 3*time.Second)["queued_keys"] != row.Transfer {
				t.Error("missing replay")
			}
			for {
				select {
				case frame := <-a.frames:
					if keys, _ := frame["queued_keys"].(string); keys != row.Public {
						t.Fatal("private keys leaked")
					}
					if frame["type"] == "control_transfer" {
						return
					}
				case <-ctx.Done():
					t.Fatal("no transfer")
				}
			}
		})
	}
}

// Exercise the sweep at exact monotonic times, independently of socket delivery.
func TestDeckIdle(t *testing.T) {
	var corpus hostedDeck
	sharedcorpus.Read(t, "deckmux_hosted", &corpus)
	if corpus.Idle != 30 || corpus.Warn != 10 {
		t.Fatal("unexpected timer settings")
	}
	ts := newTestServer(t, nil)
	s := ts.srv
	clock := hub.NewManualClock(100)
	s.clock = clock
	ctx := t.Context()
	const id = "idle"
	def := &serverconfig.SessionDefinition{Presence: true, AutoTransferIdleS: corpus.Idle, KeystrokeQueue: "display"}
	forTurn := func(name, role string) *browserConn {
		bc := &browserConn{}
		if _, err := ts.hub.RegisterBrowser(ctx, id, bc, role, false); err != nil {
			t.Fatal(err)
		}
		s.deck().GetPresenceStore(id).Add("/"+name, name, "", role, name)
		s.joinDeck(id, bc, "/"+name, def)
		return bc
	}
	a, b, c, d := forTurn("a", "admin"), forTurn("b", "admin"), forTurn("c", "admin"), forTurn("d", "admin")
	r := s.turns.sessions[id]
	act := func(bc *browserConn, typ string) []deckNotice {
		return r.advance(s, id, bc, map[string]any{"type": typ, "keys": "hi\r", "typing": true}, true)
	}
	act(a, "control_request")
	act(b, "control_request")
	act(c, "queued_input")
	act(d, "queued_input")
	tick := func(now float64) []deckNotice { clock.SetMonotonic(now); return act(nil, "") }
	if len(tick(19)) != 0 {
		t.Fatal("early warning")
	}
	if got := tick(20); len(got) != 1 || got[0].to != a || got[0].frame["seconds_remaining"] != float64(corpus.Warn) {
		t.Fatal("missing owner warning")
	}
	if len(tick(21)) != 0 {
		t.Fatal("duplicate warning")
	}
	act(a, "presence_update")
	ts.hub.SetBrowserRole(ctx, id, b, "viewer")
	s.leaveDeck(id, c)
	if got := tick(41); len(got) != 1 || got[0].frame["to_user_id"] != "/d" {
		t.Fatal("activity or authorization ignored")
	}
	if got := tick(51); len(got) != 3 {
		t.Fatal("no handoff")
	} else {
		for _, one := range got {
			keys := ""
			if one.to == d {
				keys = "hi↵"
			}
			if one.frame["reason"] != "auto_idle" || one.frame["queued_keys"] != keys {
				t.Fatal("unsafe queue delivery")
			}
		}
	}
	act(d, "control_request")
	act(a, "queued_input")
	if _, err := ts.hub.RegisterWorker(ctx, id, &fakeWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	s.deckTurn(id, nil, nil)
	if len(r.line) != 0 {
		t.Fatal("kept keys across workers")
	}
}

func TestDeckDelivery(t *testing.T) {
	ts := newTestServer(t, nil)
	s := ts.srv
	const id = "deliver"
	ctx := t.Context()
	def := &serverconfig.SessionDefinition{Presence: true, AutoTransferIdleS: 30, KeystrokeQueue: "replay"}
	store := s.deck().GetPresenceStore(id)
	join := func(name string) *browserConn {
		bc := &browserConn{}
		if _, err := ts.hub.RegisterBrowser(ctx, id, bc, "admin", false); err != nil {
			t.Fatal(err)
		}
		store.Add(name, name, "", "admin", name)
		s.joinDeck(id, bc, name, def)
		return bc
	}
	owner, first, other := join("a"), join("b"), join("b")
	r := s.turns.sessions[id]
	r.handover(0, "", owner, "handover")
	for bc, keys := range map[*browserConn]string{first: "first", other: "other"} {
		r.advance(s, id, bc, map[string]any{"type": "queued_input", "keys": keys}, true)
	}
	notices := r.handover(31, "a", first, "auto_idle")
	private := notices[len(notices)-1]
	if private.to != first || private.frame["queued_keys"] != "first" || !s.maySendDeck(id, r, private) || len(r.line) != 0 {
		t.Fatal("only the sender should get a private transfer, with other tabs dequeued")
	}
	ts.hub.SetBrowserRole(ctx, id, first, "viewer")
	if s.maySendDeck(id, r, private) {
		t.Fatal("demoted browser")
	}
	ts.hub.SetBrowserRole(ctx, id, first, "admin")
	store.ClearOwner()
	if s.maySendDeck(id, r, private) {
		t.Fatal("no owner")
	}
	for _, n := range r.handover(32, "", other, "handover") {
		if n.frame["queued_keys"] != "" {
			t.Fatal("another tab kept stale text")
		}
	}
	if s.maySendDeck(id, r, private) {
		t.Fatal("stale transfer after re-entry")
	}

	other.onlyWatches = true
	if len(r.advance(s, id, other, map[string]any{"type": "control_request"}, true)) != 0 {
		t.Fatal("watcher transferred control")
	}
	other.onlyWatches = false
	fresh := r.handover(33, "b", first, "handover")[0]
	if _, err := ts.hub.RegisterWorker(ctx, id, &fakeWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	if s.maySendDeck(id, r, fresh) {
		t.Fatal("worker replaced")
	}
	fresh.to.visit = &withdrawal.Visit{}
	fresh.to.visit.Finish(withdrawal.AccessChanged)
	if s.maySendDeck(id, r, fresh) {
		t.Fatal("revoked visit")
	}
}
