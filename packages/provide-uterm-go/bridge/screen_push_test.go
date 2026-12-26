//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package bridge

import (
	"context"
	"testing"
	"time"
)

// pushingBridge is a bridge as it is between Start and Stop, without a socket.
func pushingBridge(delay time.Duration) (*TermBridge, *mockSession) {
	session := &mockSession{snapshot: map[string]any{"screen": "now"}}
	b := newBridge(&mockWorker{session: session})
	b.pushDelay = delay
	b.setRunning(true)
	b.AttachSession()
	return b, session
}

// screens counts the screens among what b has to send.
func screens(b *TermBridge) (n int) {
	for len(b.sendQ) > 0 {
		if f := <-b.sendQ; !f.isTerm && f.control["screen"] == "now" {
			n++
		}
	}
	return n
}

// A worker sends its screen when it changes, unasked, and once for a burst.
func TestTheScreenIsSentAfterItChanged(t *testing.T) {
	b, session := pushingBridge(20 * time.Millisecond)
	for change := 1; change <= 2; change++ {
		for range 5 {
			session.fire(map[string]any{}, []byte("x"))
		}
		waitFor(t, "the screen", func() bool { return len(b.sendQ) >= 6 })
		time.Sleep(60 * time.Millisecond)
		if n := screens(b); n != 1 {
			t.Fatalf("change %d: %d screens, want 1", change, n)
		}
	}
}

func TestAStoppedBridgeSendsNoScreen(t *testing.T) {
	b, session := pushingBridge(20 * time.Millisecond)
	session.fire(map[string]any{}, []byte("x"))
	b.Stop()
	time.Sleep(60 * time.Millisecond)
	if n := screens(b); n != 0 {
		t.Fatalf("%d screens after Stop", n)
	}
}

func TestAScreenIsSentOnRequestOnly(t *testing.T) {
	b, session := pushingBridge(20 * time.Millisecond)
	b.screensOnRequest = true
	session.fire(map[string]any{}, []byte("x"))
	time.Sleep(60 * time.Millisecond)
	if n := screens(b); n != 0 {
		t.Fatalf("%d screens nobody asked for", n)
	}
}

func TestScreensArePushedAsOftenAsTheReferenceDoes(t *testing.T) {
	if b := newBridge(&mockWorker{}); b.pushDelay != 100*time.Millisecond {
		t.Fatalf("pushDelay = %v", b.pushDelay)
	}
}

func TestRepaintSendsTheScreenAtOnce(t *testing.T) {
	b, _ := pushingBridge(time.Hour)
	b.Repaint()
	if n := screens(b); n != 1 {
		t.Fatalf("%d screens, want 1", n)
	}
}

func TestAWorkerSaysFramesOfItsOwn(t *testing.T) {
	b, _ := pushingBridge(time.Hour)
	b.Say([]map[string]any{{"type": "worker_hello"}, {"type": "snapshot"}, {"type": "term", "data": "printed"}})
	for _, want := range []string{"worker_hello", "snapshot"} {
		if f := <-b.sendQ; f.control["type"] != want {
			t.Errorf("%v, want %s", f.control, want)
		}
	}
	if f := <-b.sendQ; !f.isTerm || f.data != "printed" {
		t.Errorf("%+v, want output", f)
	}
}

func TestTheEndOfASessionWaitsForNobodyWhoIsGone(t *testing.T) {
	b, _ := pushingBridge(time.Hour)
	b.sendQ = make(chan queuedFrame) // nobody takes anything
	ended := make(chan struct{})
	close(ended)
	ctx, cancel := context.WithCancel(t.Context())
	time.AfterFunc(10*time.Millisecond, cancel)
	b.endLoop(ctx, ended)
	if ctx.Err() == nil {
		t.Error("said its last to nobody")
	}
}
