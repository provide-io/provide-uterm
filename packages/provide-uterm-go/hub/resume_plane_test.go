//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"
	"testing"

	cp "github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlplane/memory"
)

var errPlaneDown = errors.New("the control plane is down")

// failingPlane is a control plane that fails at what fails names.
type failingPlane struct {
	cp.Engine
	fails string
}

func (p *failingPlane) Begin(ctx context.Context) (cp.Tx, error) {
	if err := ctx.Err(); err != nil || p.fails == "begin" {
		return nil, errors.Join(err, errPlaneDown)
	}
	return p.Engine.Begin(ctx)
}

func (p *failingPlane) TokenStore(tx cp.Tx) cp.TokenStore {
	if p.fails == "work" {
		return failingTokens{}
	}
	return p.Engine.TokenStore(tx)
}

type failingTokens struct{ cp.TokenStore }

func (failingTokens) CreateResumeToken(context.Context, cp.ResumeTokenRecord) error {
	return errPlaneDown
}

func (failingTokens) GetResumeToken(context.Context, string) (*cp.ResumeTokenRecord, error) {
	return nil, errPlaneDown
}

func (failingTokens) ConsumeResumeToken(context.Context, string, float64) (*cp.ResumeTokenRecord, error) {
	return nil, errPlaneDown
}

func (failingTokens) RevokeResumeToken(context.Context, string, float64) error { return errPlaneDown }

func planeStore() (*ControlPlaneResumeStore, *failingPlane, *ManualClock) {
	clock := NewManualClock(5000)
	clock.SetMonotonic(1000)
	plane := &failingPlane{Engine: memory.New(cp.Config{})}
	return NewControlPlaneResumeStore(plane, clock), plane, clock
}

func TestAKeptTokenIsMeasuredByTheClockOfThisServer(t *testing.T) {
	store, plane, _ := planeStore()
	token, err := store.Create(bg(), "w1", "operator", 300, "ann")
	if err != nil {
		t.Fatal(err)
	}
	mustEqual(t, store.MarkHijackOwner(bg(), token, true), nil, "mark")

	// Another server, half a minute later, that has run for ten seconds.
	later := NewManualClock(5030)
	later.SetMonotonic(10)
	session, err := NewControlPlaneResumeStore(plane, later).Get(bg(), token)
	if err != nil || session == nil {
		t.Fatalf("%v, %v", session, err)
	}
	mustEqual(t, *session, ResumeSession{
		Token: token, WorkerID: "w1", Role: "operator", CreatedAt: -20, ExpiresAt: 280,
		WasHijackOwner: true, WallCreatedAt: 5000, Holder: "ann",
	}, "session")
}

func TestAKeptTokenIsGoodOnceAndUntilItEnds(t *testing.T) {
	store, _, clock := planeStore()
	uses := map[string]func(context.Context, string) (*ResumeSession, error){"get": store.Get, "consume": store.Consume}
	for name, use := range uses {
		clock.SetWall(5000)
		token, _ := store.Create(bg(), "w1", "viewer", 10, "")
		clock.SetWall(5010)
		if session, err := use(bg(), token); session == nil || err != nil {
			t.Errorf("%s at its end: %v, %v", name, session, err)
		}
		token, _ = store.Create(bg(), "w1", "viewer", 10, "")
		clock.SetWall(5021)
		if session, err := use(bg(), token); session != nil || err != nil {
			t.Errorf("%s after its end: %v, %v", name, session, err)
		}
	}

	token, _ := store.Create(bg(), "w1", "viewer", 10, "")
	first, _ := store.Consume(bg(), token)
	second, err := store.Consume(bg(), token)
	if first == nil || second != nil || err != nil {
		t.Errorf("consumed twice: %v, %v, %v", first, second, err)
	}
	mustEqual(t, store.MarkHijackOwner(bg(), token, true), nil, "a used one is not marked")
	if session, _ := store.Get(bg(), token); session != nil {
		t.Errorf("a used token is back: %+v", session)
	}

	token, _ = store.Create(bg(), "w1", "viewer", 10, "")
	mustEqual(t, store.Revoke(bg(), token), nil, "revoke")
	if session, _ := store.Get(bg(), token); session != nil {
		t.Errorf("a revoked token is good: %+v", session)
	}
}

func TestWhoeverLeavesStillHasTheirTokenNoted(t *testing.T) {
	store, _, _ := planeStore()
	token, _ := store.Create(bg(), "w1", "admin", 10, "")
	gone, cancel := context.WithCancel(bg())
	cancel()
	mustEqual(t, store.MarkHijackOwner(gone, token, true), nil, "mark")
	session, _ := store.Get(bg(), token)
	mustTrue(t, session.WasHijackOwner, "noted")
}

func TestAPlaneThatFailsIsToldOf(t *testing.T) {
	store, plane, _ := planeStore()
	token, _ := store.Create(bg(), "w1", "admin", 10, "")
	for _, plane.fails = range []string{"begin", "work"} {
		made, err := store.Create(bg(), "w1", "admin", 10, "")
		if made != "" || !errors.Is(err, errPlaneDown) {
			t.Errorf("%s: create: %q, %v", plane.fails, made, err)
		}
		for name, use := range map[string]func(context.Context, string) (*ResumeSession, error){"get": store.Get, "consume": store.Consume} {
			if session, err := use(bg(), token); session != nil || !errors.Is(err, errPlaneDown) {
				t.Errorf("%s: %s: %v, %v", plane.fails, name, session, err)
			}
		}
		if err := store.MarkHijackOwner(bg(), token, true); !errors.Is(err, errPlaneDown) {
			t.Errorf("%s: mark: %v", plane.fails, err)
		}
		if err := store.Revoke(bg(), token); !errors.Is(err, errPlaneDown) {
			t.Errorf("%s: revoke: %v", plane.fails, err)
		}
	}
	plane.fails = ""
	if session, err := store.Get(bg(), token); session == nil || session.WasHijackOwner || err != nil {
		t.Errorf("the token is not as it was: %+v, %v", session, err)
	}
}

type heldWS struct {
	*fakeBrowserWS
	holder string
}

func (h heldWS) ResumeHolder() string { return h.holder }

func TestATokenIsGivenToItsHolder(t *testing.T) {
	store, _, _ := planeStore()
	h, _ := newTestHub(t, func(c *TermHubConfig) { c.ResumeStore = store })
	for holder, ws := range map[string]BrowserConn{"ann": heldWS{newBrowserWS("a"), "ann"}, "": newBrowserWS("b")} {
		state, err := h.Conn.RegisterBrowser(bg(), "w", ws, "admin", false)
		if err != nil {
			t.Fatal(err)
		}
		session, err := store.Get(bg(), state["resume_token"].(string))
		if err != nil || session == nil || session.Holder != holder {
			t.Errorf("%+v, %v, want the holder %q", session, err, holder)
		}
	}
}
