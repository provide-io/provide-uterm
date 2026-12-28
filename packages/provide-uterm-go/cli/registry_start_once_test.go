//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// dialled is what a dial of [slowDial] comes to.
type dialled struct {
	conn *fakeConnector
	err  error
}

// A retry can wake up just as a restart replaces its attempt for the same session.
func TestSupersededRetryLeavesTheNewStartAlone(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
		t.Fatal("the old attempt dialled after a restart")
		return nil, nil
	}
	old, current := &bringUp{id: "s"}, &bringUp{id: "s"}
	entry := &sessionEntry{
		def:       serverconfig.SessionDefinition{SessionID: "s"},
		starting:  current,
		lifecycle: server.LifecycleStarting,
	}
	wait, err := r.tryOnce(t.Context(), entry, old)
	if !r.mu.TryLock() {
		t.Fatal("the old attempt kept the registry locked")
	}
	defer r.mu.Unlock()
	if err != nil || wait != 0 || entry.starting != current || entry.lifecycle != server.LifecycleStarting {
		t.Fatalf("unexpected retry or change to the new start: wait %v, error %v, state %s", wait, err, entry.lifecycle)
	}
}

// slowDial is a registry with a session, s, whose dials say on begun that they do, and end
// with what ends is sent.
func slowDial(t *testing.T) (r *SessionRegistryImpl, begun chan serverconfig.SessionDefinition, ends chan dialled) {
	t.Helper()
	r = NewSessionRegistry(&serverconfig.UtermServerConfig{})
	begun, ends = make(chan serverconfig.SessionDefinition, 4), make(chan dialled)
	r.connect = func(_ context.Context, def serverconfig.SessionDefinition) (connectors.Connector, error) {
		begun <- def
		if end := <-ends; end.err != nil {
			return nil, end.err
		} else {
			return end.conn, nil
		}
	}
	plainSession(t, r, map[string]any{"session_id": "s"})
	return r, begun, ends
}

// startNow starts s, which has to be said to be starting, at once.
func startNow(ctx context.Context, t *testing.T, r *SessionRegistryImpl) {
	t.Helper()
	if status, err := r.StartSession(ctx, "s"); err != nil || status.LifecycleState != server.LifecycleStarting {
		t.Fatalf("%+v, %v", status, err)
	}
}

func dialsNoMore(t *testing.T, begun chan serverconfig.SessionDefinition) {
	t.Helper()
	select {
	case <-begun:
		t.Fatal("dialled once more")
	case <-time.After(50 * time.Millisecond):
	}
}

func TestASessionIsDialledOnce(t *testing.T) {
	r, begun, ends := slowDial(t)
	ctx := context.Background()
	impatient, cancel := context.WithCancel(ctx)
	startNow(impatient, t, r)
	cancel() // The end of who asked for it is not the session's.
	<-begun
	startNow(ctx, t, r)
	dialsNoMore(t, begun)
	ends <- dialled{conn: newFakeConnector()}
	if status, err := attempted(ctx, r, "s"); err != nil || status.LifecycleState != server.LifecycleRunning || !status.Connected {
		t.Errorf("%+v, %v", status, err)
	}
	if status, err := r.StartSession(ctx, "s"); err != nil || status.LifecycleState != server.LifecycleRunning {
		t.Errorf("one that runs: %+v, %v", status, err)
	}
	dialsNoMore(t, begun)
}

func TestASessionStoppedDuringItsDialStaysStopped(t *testing.T) {
	r, begun, ends := slowDial(t)
	ctx := context.Background()
	startNow(ctx, t, r)
	<-begun
	if _, err := r.StopSession(ctx, "s"); err != nil {
		t.Fatal(err)
	}
	startNow(ctx, t, r)
	// The first dial has not ended, and may hold what the second is to have.
	dialsNoMore(t, begun)
	late := newFakeConnector()
	ends <- dialled{conn: late}
	<-begun
	if late.IsConnected() {
		t.Error("the connector of a stopped session is still connected")
	}
	if err := r.DeleteSession(ctx, "s"); err != nil {
		t.Fatal(err)
	}
	late = newFakeConnector()
	ends <- dialled{conn: late}
	waitFor(t, "the end of a deleted session's connector", func() bool { return !late.IsConnected() })
	if _, err := r.GetSession(ctx, "s"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Errorf("%v", err)
	}
	dialsNoMore(t, begun)
}

// What waits for the end of an earlier dial is stopped like any other.
func TestASessionThatIsNotYetDialledCanBeStopped(t *testing.T) {
	r, begun, ends := slowDial(t)
	ctx := context.Background()
	for range 2 {
		startNow(ctx, t, r)
		if status, err := r.StopSession(ctx, "s"); err != nil || status.LifecycleState != server.LifecycleStopped {
			t.Fatalf("%+v, %v", status, err)
		}
	}
	select {
	case <-begun: // The first got as far as its dial, or not.
		ends <- dialled{err: context.Canceled}
	case <-time.After(50 * time.Millisecond):
	}
	r.Shutdown(ctx)
	dialsNoMore(t, begun)
	if status, _ := r.GetSession(ctx, "s"); status.LifecycleState != server.LifecycleStopped || status.LastError != nil {
		t.Errorf("%+v", status)
	}
}

func TestTheModeSetDuringTheDialCounts(t *testing.T) {
	r, begun, ends := slowDial(t)
	ctx := context.Background()
	startNow(ctx, t, r)
	<-begun
	if _, err := r.SetMode(ctx, "s", "hijack"); err != nil {
		t.Fatal(err)
	}
	conn := newFakeConnector()
	ends <- dialled{conn: conn}
	_, _ = attempted(ctx, r, "s")
	if conn.mode != "hijack" {
		t.Errorf("mode %q", conn.mode)
	}
}
