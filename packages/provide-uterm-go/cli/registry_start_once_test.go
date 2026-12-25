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

// slowDial is a registry with a session "s" whose dials say when they begin and
// end with the connector they are given.
func slowDial(t *testing.T) (r *SessionRegistryImpl, begun chan struct{}, connected chan *fakeConnector) {
	t.Helper()
	r = NewSessionRegistry(&serverconfig.UtermServerConfig{})
	begun, connected = make(chan struct{}, 4), make(chan *fakeConnector)
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
		begun <- struct{}{}
		return <-connected, nil
	}
	plainSession(t, r, map[string]any{"session_id": "s"})
	return r, begun, connected
}

type started struct {
	status *server.SessionStatus
	err    error
}

func startAsync(ctx context.Context, r *SessionRegistryImpl) chan started {
	done := make(chan started, 1)
	go func() {
		status, err := r.StartSession(ctx, "s")
		done <- started{status, err}
	}()
	return done
}

// However many ask for a session while it is being dialled, it is dialled once,
// and they all get what became of it.
func TestASessionIsDialledOnce(t *testing.T) {
	r, begun, connected := slowDial(t)
	ctx := context.Background()
	first := startAsync(ctx, r)
	<-begun
	second := startAsync(ctx, r)
	impatient, cancel := context.WithCancel(ctx)
	third := startAsync(impatient, r)
	cancel()
	if got := <-third; !errors.Is(got.err, context.Canceled) {
		t.Errorf("one that gave up waiting: %+v", got)
	}
	select {
	case <-begun:
		t.Fatal("dialled twice")
	case got := <-second:
		t.Fatalf("answered before the dial ended: %+v", got)
	case <-time.After(50 * time.Millisecond):
	}
	connected <- newFakeConnector()
	for _, done := range []chan started{first, second} {
		if got := <-done; got.err != nil || got.status.LifecycleState != server.LifecycleRunning || !got.status.Connected {
			t.Errorf("%+v", got)
		}
	}
}

// A session stopped while it is dialled stays stopped, one that is deleted then
// is not found, and what was dialled is hung up.
func TestASessionStoppedDuringItsDialStaysStopped(t *testing.T) {
	r, begun, connected := slowDial(t)
	ctx := context.Background()
	first := startAsync(ctx, r)
	<-begun
	if _, err := r.StopSession(ctx, "s"); err != nil {
		t.Fatal(err)
	}
	late := newFakeConnector()
	connected <- late
	if got := <-first; got.err != nil || got.status.LifecycleState != server.LifecycleStopped {
		t.Errorf("%+v", got)
	}
	if late.IsConnected() {
		t.Error("the connector of a stopped session is still connected")
	}

	second := startAsync(ctx, r)
	<-begun
	waiting := startAsync(ctx, r)
	if err := r.DeleteSession(ctx, "s"); err != nil {
		t.Fatal(err)
	}
	late = newFakeConnector()
	connected <- late
	for _, done := range []chan started{second, waiting} {
		if got := <-done; !errors.Is(got.err, server.ErrSessionNotFound) {
			t.Errorf("%+v", got)
		}
	}
	if late.IsConnected() {
		t.Error("the connector of a deleted session is still connected")
	}
}

// The mode a session was put in while it was dialled is the one it starts in.
func TestTheModeSetDuringTheDialCounts(t *testing.T) {
	r, begun, connected := slowDial(t)
	ctx := context.Background()
	first := startAsync(ctx, r)
	<-begun
	if _, err := r.SetMode(ctx, "s", "hijack"); err != nil {
		t.Fatal(err)
	}
	conn := newFakeConnector()
	connected <- conn
	<-first
	if conn.mode != "hijack" {
		t.Errorf("mode %q", conn.mode)
	}
}
