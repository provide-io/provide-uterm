//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// resumption is a session "s" with a worker, and whoever attaches to it.
type resumption struct {
	*testServer
	t      *testing.T
	ctx    context.Context
	url    string
	store  *faultyResumeStore
	worker *lifecycleRecordingWorker
}

func newResumption(t *testing.T, change func(*serverconfig.UtermServerConfig)) *resumption {
	t.Helper()
	r := &resumption{t: t, store: &faultyResumeStore{InMemoryResumeStore: hub.NewInMemoryResumeStore(nil, nil)}, worker: &lifecycleRecordingWorker{}}
	r.testServer = newTestServer(t, func(cfg *serverconfig.UtermServerConfig, deps *Deps) {
		change(cfg)
		deps.Hub = hub.NewTermHub(hub.TermHubConfig{Clock: deps.Clock, Logger: deps.Logger, ResumeStore: r.store})
	})
	r.reg.add("s", "owner", "public")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	t.Cleanup(cancel)
	r.ctx = ctx
	if _, err := r.hub.RegisterWorker(ctx, "s", r.worker); err != nil {
		t.Fatal(err)
	}
	r.mode("hijack")
	base, closeFn := wsServer(t, r.testServer)
	t.Cleanup(closeFn)
	r.url = base + "/ws/browser/s/term"
	return r
}

func (r *resumption) mode(mode string) {
	r.t.Helper()
	if _, _, err := r.hub.SetInputMode(r.ctx, "s", mode); err != nil {
		r.t.Fatal(err)
	}
}

// attach connects a browser, and gives its resume token.
func (r *resumption) attach(role string) (*browserClient, string) {
	r.t.Helper()
	return r.attachAs("somebody", role)
}

func (r *resumption) attachAs(who, role string) (*browserClient, string) {
	r.t.Helper()
	b := dialBrowser(r.t, r.ctx, r.url, who, role)
	r.t.Cleanup(func() { _ = b.conn.Close(websocket.StatusNormalClosure, "") })
	token, _ := b.waitFrame(r.t, "hello", 5*time.Second)["resume_token"].(string)
	return b, token
}

func (r *resumption) hijack(b *browserClient) {
	r.t.Helper()
	b.send(r.t, r.ctx, map[string]any{"type": "hijack_request"})
	b.waitFrameWhere(r.t, "hijack_state", 5*time.Second, func(f map[string]any) bool { return f["owner"] == "me" })
}

// tokenOfAnOwner is the token of a browser that went while it held the hijack.
func (r *resumption) tokenOfAnOwner() string {
	r.t.Helper()
	b, token := r.attach("admin")
	r.hijack(b)
	_ = b.conn.Close(websocket.StatusNormalClosure, "")
	waitUntil(r.t, 5*time.Second, func() bool { return !r.hub.CheckStillHijacked("s") })
	return token
}

// resume is the hello that answers the token, nil when there is none.
func (r *resumption) resume(b *browserClient, token string) map[string]any {
	r.t.Helper()
	b.send(r.t, r.ctx, map[string]any{"type": "resume", "token": token})
	b.send(r.t, r.ctx, map[string]any{"type": "ping"})
	for {
		select {
		case frame := <-b.frames:
			if frame["type"] == "hello" || frame["type"] == "pong" {
				if frame["type"] == "pong" {
					return nil
				}
				return frame
			}
		case <-r.ctx.Done():
			r.t.Fatal("no answer")
		}
	}
}

func (r *resumption) stillGood(token string) bool {
	session, err := r.store.Get(r.ctx, token)
	return err == nil && session != nil
}

// commands are the pauses and resumes that the worker was told, in order.
func (r *resumption) commands() []string {
	told := []string{}
	for _, payload := range r.worker.snapshot() {
		for _, action := range []string{"pause", "resume"} {
			if strings.Contains(payload, `"action":"`+action+`"`) {
				told = append(told, action)
			}
		}
	}
	return told
}

func asConfigured(*serverconfig.UtermServerConfig) {}

// A token brings nobody more than he may do himself, and nobody more than it
// was issued for.
func TestAResumeTakesTheLowerRole(t *testing.T) {
	r := newResumption(t, asConfigured)
	token := r.tokenOfAnOwner()
	viewer, viewersToken := r.attach("viewer")
	hello := r.resume(viewer, token)
	if hello["role"] != "viewer" || hello["can_hijack"] != false || hello["hijacked_by_me"] != false || r.hub.CheckStillHijacked("s") {
		t.Errorf("a viewer with an owner's token: %v", hello)
	}
	if r.stillGood(token) || r.stillGood(viewersToken) || !r.stillGood(hello["resume_token"].(string)) {
		t.Error("a used token is good, or the new one is not")
	}

	_ = viewer.conn.Close(websocket.StatusNormalClosure, "")
	admin, _ := r.attach("admin")
	hello = r.resume(admin, hello["resume_token"].(string))
	if hello["role"] != "viewer" || hello["can_hijack"] != false {
		t.Errorf("an admin with a viewer's token: %v", hello)
	}
	admin.send(t, r.ctx, map[string]any{"type": "hijack_request"})
	if refusal := admin.waitFrame(t, "error", 5*time.Second); refusal["message"] != "Hijack requires admin role." {
		t.Errorf("%v", refusal)
	}
}

// A token is good for whom it was given to; shown by anybody else it is good for nobody.
func TestATokenThatSomebodyElseShowsIsEnded(t *testing.T) {
	r := newResumption(t, asConfigured)
	token := r.tokenOfAnOwner()
	other, _ := r.attachAs("somebody else", "admin")
	if hello := r.resume(other, token); hello != nil || r.hub.CheckStillHijacked("s") {
		t.Errorf("somebody else is let in with it: %v", hello)
	}
	if r.stillGood(token) {
		t.Error("a token that somebody else has is good")
	}
}

// A session of the configuration is made anew with each server, and is the one that it was.
func TestASessionOfTheConfigurationIsTheSameOne(t *testing.T) {
	made := time.Now().Add(time.Hour)
	for name, now := range map[string]time.Time{"as configured": made, "made again": made.Add(time.Second)} {
		r := newResumption(t, func(cfg *serverconfig.UtermServerConfig) {
			cfg.Sessions = []serverconfig.SessionDefinition{{SessionID: "s", CreatedAt: made}}
		})
		r.reg.defs["s"].CreatedAt = now
		token := r.tokenOfAnOwner()
		b, _ := r.attach("admin")
		if hello := r.resume(b, token); (hello != nil) != now.Equal(made) {
			t.Errorf("%s: %v", name, hello)
		}
	}
}

func TestResumedRole(t *testing.T) {
	for _, row := range [][3]string{
		{"admin", "admin", "admin"},
		{"admin", "operator", "operator"},
		{"admin", "viewer", "viewer"},
		{"operator", "admin", "operator"},
		{"operator", "operator", "operator"},
		{"operator", "viewer", "viewer"},
		{"viewer", "admin", "viewer"},
		{"viewer", "operator", "viewer"},
		{"viewer", "viewer", "viewer"},
		{"operator", "made up", "operator"},
	} {
		if got := resumedRole(row[0], row[1]); got != row[2] {
			t.Errorf("%s with the token of %s: %s, want %s", row[0], row[1], got, row[2])
		}
	}
}

// Who gets the hijack back gets the worker paused with it.
func TestAReclaimedHijackPausesTheWorker(t *testing.T) {
	r := newResumption(t, asConfigured)
	token := r.tokenOfAnOwner()
	b, _ := r.attach("admin")
	hello := r.resume(b, token)
	if hello["hijacked_by_me"] != true || hello["role"] != "admin" {
		t.Errorf("%v", hello)
	}
	if told := r.commands(); !reflect.DeepEqual(told, []string{"pause", "resume", "pause"}) {
		t.Errorf("the worker was told %v", told)
	}
	_ = b.conn.Close(websocket.StatusNormalClosure, "")
	waitUntil(t, 5*time.Second, func() bool { return len(r.commands()) == 4 })
	if told := r.commands(); told[3] != "resume" {
		t.Errorf("the worker was told %v", told)
	}
}

// A resume that does not come to pass leaves things as they were: nobody holds
// the hijack, the worker runs, and there is no token but the old ones.
func TestAResumeThatFailsHalfway(t *testing.T) {
	for name, arm := range map[string]func(*faultyResumeStore){
		"no new token":        func(s *faultyResumeStore) { s.failCreate = true },
		"used by another":     func(s *faultyResumeStore) { s.failConsume = true },
		"not bound to socket": func(s *faultyResumeStore) { s.failRevoke = true },
	} {
		t.Run(name, func(t *testing.T) {
			r := newResumption(t, asConfigured)
			token := r.tokenOfAnOwner()
			b, _ := r.attach("admin")
			arm(r.store)
			if hello := r.resume(b, token); hello != nil {
				t.Errorf("resumed: %v", hello)
			}
			if r.hub.CheckStillHijacked("s") {
				t.Error("hijacked")
			}
			if told := r.commands(); !reflect.DeepEqual(told, []string{"pause", "resume", "pause", "resume"}) {
				t.Errorf("the worker was told %v", told)
			}
			if good := name != "not bound to socket"; r.stillGood(token) != good {
				t.Errorf("the token is good: %t", !good)
			}
		})
	}
}

// A session made anew under the same id does not know the tokens of the old
// one, and one that is gone knows none.
func TestATokenIsOfOneSession(t *testing.T) {
	r := newResumption(t, asConfigured)
	token := r.tokenOfAnOwner()
	b, _ := r.attach("admin")
	issued, _ := r.store.Get(r.ctx, token)
	at := time.Unix(0, int64(issued.WallCreatedAt*1e9))
	def, _ := r.reg.GetDefinition(r.ctx, "s")
	def.CreatedAt = at.Add(time.Millisecond)
	if hello := r.resume(b, token); hello != nil {
		t.Errorf("resumed into a new session: %v", hello)
	}
	r.reg.mu.Lock()
	delete(r.reg.defs, "s")
	r.reg.mu.Unlock()
	if hello := r.resume(b, token); hello != nil {
		t.Errorf("resumed into no session: %v", hello)
	}
	r.reg.add("s", "owner", "public")
	def, _ = r.reg.GetDefinition(r.ctx, "s")
	def.CreatedAt = at.Add(-time.Millisecond)
	if hello := r.resume(b, token); hello["hijacked_by_me"] != true {
		t.Errorf("not resumed into its own session: %v", hello)
	}
}

// Somebody else has the hijack by now: the resume is refused and the token kept,
// or, where the configuration allows it, gives the role only. An open session
// has no hijack to miss.
func TestAnOwnerWhoComesBackTooLate(t *testing.T) {
	for _, allowed := range []bool{false, true} {
		r := newResumption(t, func(cfg *serverconfig.UtermServerConfig) { cfg.AllowStaleOwnerRoleResume = allowed })
		token := r.tokenOfAnOwner()
		other, _ := r.attach("admin")
		r.hijack(other)
		b, _ := r.attach("admin")
		hello := r.resume(b, token)
		if (hello != nil) != allowed || r.stillGood(token) == allowed {
			t.Errorf("allowed %t: %v", allowed, hello)
		}
		if allowed && (hello["role"] != "admin" || hello["hijacked"] != true || hello["hijacked_by_me"] != false) {
			t.Errorf("%v", hello)
		}
	}

	r := newResumption(t, asConfigured)
	token := r.tokenOfAnOwner()
	r.mode("open")
	b, _ := r.attach("admin")
	if hello := r.resume(b, token); hello["role"] != "admin" || hello["hijacked"] != false {
		t.Errorf("open: %v", hello)
	}

	r = newResumption(t, func(cfg *serverconfig.UtermServerConfig) { cfg.AllowStaleOwnerRoleResume = true })
	token = r.tokenOfAnOwner()
	if _, err := r.hub.DisconnectWorker(r.ctx, "s"); err != nil {
		t.Fatal(err)
	}
	b, _ = r.attach("admin")
	if hello := r.resume(b, token); hello != nil || !r.stillGood(token) {
		t.Errorf("without a worker: %v", hello)
	}
}
