//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"net"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/session"
)

// hubLinkedRegistry is a registry wired to a real hub, with fake connectors and
// a manager URL nothing is listening on: the bridges it builds are real and
// really try to dial, which is what these tests are about — that a started
// session builds one at all, and only one.
func hubLinkedRegistry(t *testing.T) (*SessionRegistryImpl, *hub.TermHub) {
	t.Helper()
	r := newTestRegistry(t)
	h := hub.NewTermHub(hub.TermHubConfig{})
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	r.SetHubLink(ctx, h, "http://127.0.0.1:1", "")
	t.Cleanup(func() { _, _ = r.StopSession(context.Background(), "provide-shell") })
	return r, h
}

// A started session gets exactly one worker bridge, and a second start does not
// stack another on top: two bridges for one session would mean two sockets
// racing to be the worker the hub pauses.
func TestStartingASessionAttachesOneWorkerBridge(t *testing.T) {
	r, _ := hubLinkedRegistry(t)
	ctx := context.Background()

	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	r.mu.Lock()
	first := r.entries["provide-shell"].bridge
	r.mu.Unlock()
	if first == nil {
		t.Fatal("a started session must attach a worker bridge")
	}

	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("StartSession again: %v", err)
	}
	r.mu.Lock()
	second := r.entries["provide-shell"].bridge
	// StartSession returns early for a session that is already connected, so
	// the attach itself is asked directly here: a restart that got as far as a
	// second attach must still leave one bridge, not two sockets racing to be
	// the worker.
	r.startWorkerBridge(r.entries["provide-shell"])
	third := r.entries["provide-shell"].bridge
	r.mu.Unlock()
	if second != first || third != first {
		t.Fatal("attaching again replaced the worker bridge instead of keeping it")
	}
}

// What a session prints reaches the hub as the text it stands for: a program of this
// computer prints UTF-8, and an old board CP437. A character may come in two reads.
func TestWhatASessionPrintsReachesTheHubAsText(t *testing.T) {
	listener, err := (&net.ListenConfig{}).Listen(t.Context(), "tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = listener.Close() }()
	speak := make(chan struct{})
	go func() {
		if board, err := listener.Accept(); err == nil {
			<-speak
			_, _ = board.Write([]byte{0xc9, 0xcd, 0xbb, 0x82})
		}
	}()
	for kind, row := range map[string]struct {
		config map[string]any
		typed  func()
		want   string
	}{
		"telnet": {
			map[string]any{"host": "127.0.0.1", "port": listener.Addr().(*net.TCPAddr).Port},
			func() { close(speak) }, "\u2554\u2550\u2557\u00e9",
		},
		"pty": {
			map[string]any{"command": "/bin/sh", "args": []any{"-c", `read x; printf 'h\303'; sleep 0.2; printf '\251llo \342\224\200!'; sleep 5`}},
			func() {}, "h\u00e9llo \u2500!",
		},
	} {
		conn, err := connectors.Build("s1", "S", kind, row.config)
		if err != nil {
			t.Fatal(err)
		}
		if err := conn.Start(t.Context()); err != nil {
			t.Fatal(err)
		}
		sink, hubURL := newWorkerSink(t)
		r := newTestRegistry(t)
		r.SetHubLink(t.Context(), hub.NewTermHub(hub.TermHubConfig{}), hubURL, "")
		r.mu.Lock()
		e := r.entries["provide-shell"]
		e.conn = conn
		r.startWorkerBridge(e)
		link := e.bridge
		r.mu.Unlock()
		waitFor(t, "the worker socket", sink.helloed)
		row.typed()
		_ = conn.HandleInput(t.Context(), "\n")
		waitFor(t, kind+" as text", func() bool {
			sink.mu.Lock()
			defer sink.mu.Unlock()
			return strings.HasSuffix(sink.term.String(), row.want)
		})
		link.Stop()
		_ = conn.Stop(t.Context())
	}
}

// Stopping a session takes its worker away. A bridge that outlived its
// connector would keep the session looking leasable after its terminal was
// gone.
func TestStoppingASessionDetachesTheWorkerBridge(t *testing.T) {
	r, _ := hubLinkedRegistry(t)
	ctx := context.Background()

	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	if _, err := r.StopSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("StopSession: %v", err)
	}
	r.mu.Lock()
	br := r.entries["provide-shell"].bridge
	r.mu.Unlock()
	if br != nil {
		t.Fatal("the worker bridge outlived the session it belonged to")
	}
}

// Deleting a session takes its worker away too. Deletion is the more final of
// the two teardowns, so a bridge left attached here reconnects forever against
// a session id the registry can no longer even list.
func TestDeletingASessionDetachesTheWorkerBridge(t *testing.T) {
	r, _ := hubLinkedRegistry(t)
	ctx := context.Background()

	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	// The entry leaves the map on delete, so hold it to inspect afterwards.
	r.mu.Lock()
	e := r.entries["provide-shell"]
	r.mu.Unlock()
	if e.bridge == nil {
		t.Fatal("precondition: a started session must have a worker bridge")
	}

	if err := r.DeleteSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("DeleteSession: %v", err)
	}
	r.mu.Lock()
	br := e.bridge
	r.mu.Unlock()
	if br != nil {
		t.Fatal("the worker bridge outlived the session it belonged to")
	}
}

// Without a hub link the registry is the connector-only thing it was: a caller
// that never wired one (the CLI's non-server paths, and every registry unit
// test) gets a live connector and no worker.
func TestRegistryWithoutAHubLinkAttachesNoWorker(t *testing.T) {
	r := newTestRegistry(t)
	if _, err := startSession(context.Background(), r, "provide-shell"); err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	r.mu.Lock()
	br := r.entries["provide-shell"].bridge
	r.mu.Unlock()
	if br != nil {
		t.Fatal("a registry with no hub must not build a worker bridge")
	}
	// The mode sync is the same no-op, rather than a nil dereference.
	r.syncHubInputMode(context.Background(), "provide-shell", "open")
	if !r.WorkersAttached() {
		t.Fatal("with no hub, a running auto_start session is as attached as it gets")
	}
}

// WorkersAttached is what "ready" means to the live-conformance handshake: the
// auto_start sessions are up, the hub can reach them, AND each has announced the
// mode it is in. Any one of the three missing is not ready.
func TestWorkersAttachedNeedsBothHalves(t *testing.T) {
	r, h := hubLinkedRegistry(t)
	ctx := context.Background()
	// A session nobody asked to auto-start has no say in readiness: the
	// handshake waits for what the deployment declared it wanted running.
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": "manual", "connector_type": "shell"}); err != nil {
		t.Fatalf("create: %v", err)
	}
	if r.WorkersAttached() {
		t.Fatal("a session that has not started is not attached")
	}
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("StartSession: %v", err)
	}
	if r.WorkersAttached() {
		t.Fatal("a running session whose worker never reached the hub is not attached")
	}
	// Standing in for the worker socket the bridge would have opened. A socket
	// on its own is the window this gate exists to close: it is attached, but
	// the hub still holds the "hijack" default rather than the mode the worker
	// booted in, so a lease taken now is granted against the wrong state.
	st := hub.NewWorkerTermState()
	st.WorkerWS = stubWorkerWS{}
	h.Registry.Put("provide-shell", st)
	r.mu.Lock()
	link := &hubLink{registry: r, entry: r.entries["provide-shell"], bridge: r.entries["provide-shell"].bridge}
	r.mu.Unlock()
	_ = link.Connected()
	if r.WorkersAttached() {
		t.Fatal("a worker whose hello has not landed is not attached")
	}
	if _, err := h.SetWorkerHello(ctx, "provide-shell", hub.InputModeOpen, nil); err != nil {
		t.Fatalf("SetWorkerHello: %v", err)
	}
	if !r.WorkersAttached() {
		t.Fatal("a running session with a worker socket and a landed hello is attached")
	}
}

// stubWorkerWS stands in for an attached worker socket.
type stubWorkerWS struct{}

func (stubWorkerWS) SendText(context.Context, string) error { return nil }

type clearingConnector struct {
	*fakeConnector
	actions []string
}

func (c *clearingConnector) Clear() error {
	c.actions = append(c.actions, "clear")
	return nil
}

func (c *clearingConnector) Snapshot() session.Snapshot {
	c.actions = append(c.actions, "snapshot")
	return c.fakeConnector.Snapshot()
}

func TestClearRepaintsTheWorkerAfterTheConnectorClears(t *testing.T) {
	r := newTestRegistry(t)
	c := &clearingConnector{fakeConnector: newFakeConnector()}
	defer func() { _ = c.Stop(context.Background()) }()
	e := r.entries["provide-shell"]
	e.conn = c
	// Keep the bridge offline so no initial connection can request a snapshot.
	e.bridge = bridge.New(bridge.Config{Worker: &sessionWorker{conn: c}})
	if _, err := r.ClearSession(t.Context(), e.def.SessionID); err != nil {
		t.Fatal(err)
	}
	if got := strings.Join(c.actions, ","); got != "clear,snapshot" {
		t.Fatalf("connector actions = %q", got)
	}
}

func TestExternalSession(t *testing.T) {
	r, h := hubLinkedRegistry(t)
	ctx := t.Context()
	id := "worker-1"
	for _, bad := range []string{"_who", strings.Repeat("w", 65)} {
		if _, err := r.CreateSession(ctx, map[string]any{"session_id": bad, "connector_type": "external"}); err == nil {
			t.Fatal("accepted invalid worker id")
		}
	}
	st, err := r.CreateSession(ctx, map[string]any{"session_id": id, "connector_type": "external", "auto_start": true, "input_mode": "open"})
	if err != nil || st.Connected || st.AutoStart || st.InputMode != "hijack" || st.LifecycleState != "stopped" {
		t.Fatalf("new: %v %+v", err, st)
	}
	if _, err = h.RegisterWorker(ctx, id, stubWorkerWS{}); err != nil {
		t.Fatal(err)
	}
	st, err = r.RestartSession(ctx, id)
	if err != nil || !st.Connected || st.LifecycleState != "running" || r.entries[id].starting != nil {
		t.Fatalf("restart: %v %+v", err, st)
	}
	st, err = r.SetMode(ctx, id, "open")
	if err != nil || st.InputMode != "hijack" {
		t.Fatal("lowered mode")
	}
	if _, err = r.UpdateSession(ctx, id, map[string]any{"connector_config": map[string]any{"cmd": "true"}}); err == nil {
		t.Fatal("accepted connector")
	}
	data, err := r.AnalyzeSession(ctx, id)
	if err != nil || data["connected"] != true {
		t.Fatal("analysis failed")
	}
	_, _ = h.Conn.DisconnectWorker(ctx, id)
	st, err = r.GetSession(ctx, id)
	if err != nil || st.Connected || st.LifecycleState != "stopped" {
		t.Fatal("still connected")
	}
}

func TestExternalSessionRestrictsAlreadyConnectedWorker(t *testing.T) {
	r, h := hubLinkedRegistry(t)
	const id = "outside"
	attached := hub.NewWorkerTermState()
	attached.WorkerWS, attached.InputMode = stubWorkerWS{}, "open"
	h.Registry.Put(id, attached)
	if _, err := r.CreateSession(t.Context(), map[string]any{"session_id": id, "connector_type": "external"}); err != nil {
		t.Fatal(err)
	}
	if attached.InputMode != "hijack" {
		t.Fatalf("existing worker mode = %q, want hijack", attached.InputMode)
	}
}
