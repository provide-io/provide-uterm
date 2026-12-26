//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"slices"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/transports"
)

func init() {
	for _, name := range []string{"boom", "none"} {
		connectors.Register(name, func(string, string, map[string]any) (connectors.Connector, error) {
			return nil, errors.New("only a test's connect hook knows this type")
		})
	}
}

// newTestRegistry builds a registry with a scripted connect hook: connector_type
// "boom" errors, "none" yields no live connector, anything else yields a fake
// connected connector.
func newTestRegistry(t *testing.T) *SessionRegistryImpl {
	t.Helper()
	cfg := serverconfig.DefaultServerConfig()
	cfg.Recording.EnabledByDefault = true
	r := NewSessionRegistry(cfg)
	r.connect = func(_ context.Context, def serverconfig.SessionDefinition) (connectors.Connector, error) {
		switch def.ConnectorType {
		case "boom":
			return nil, &transports.SettingsError{Err: errors.New("dial failed")}
		case "none":
			return nil, nil
		default:
			return newFakeConnector(), nil
		}
	}
	return r
}

// startSession is StartSession, and its first attempt.
func startSession(ctx context.Context, r *SessionRegistryImpl, id string) (*server.SessionStatus, error) {
	if _, err := r.StartSession(ctx, id); err != nil {
		return nil, err
	}
	return attempted(ctx, r, id)
}

// attempted is the status of a session once the attempt to bring it up is over.
func attempted(ctx context.Context, r *SessionRegistryImpl, id string) (*server.SessionStatus, error) {
	for {
		r.mu.Lock()
		e := r.entries[id]
		pending := e != nil && e.starting != nil && e.lifecycle == server.LifecycleStarting
		r.mu.Unlock()
		if !pending {
			return r.GetSession(ctx, id)
		}
		time.Sleep(time.Millisecond)
	}
}

func TestRegistrySeedAndList(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	items := r.ListWithDefinitions(ctx)
	if len(items) != 1 {
		t.Fatalf("want 1 seeded session, got %d", len(items))
	}
	if items[0].Status.SessionID != "provide-shell" {
		t.Fatalf("unexpected seed: %s", items[0].Status.SessionID)
	}
	// Recording default propagates.
	if !items[0].Status.RecordingEnabled {
		t.Error("recording should default to enabled")
	}
	// Seeding a duplicate id is a no-op.
	r.seed(*items[0].Definition)
	if got := len(r.ListWithDefinitions(ctx)); got != 1 {
		t.Fatalf("duplicate seed changed count to %d", got)
	}
}

func TestStartAutoStartSessions(t *testing.T) {
	r := newTestRegistry(t) // DefaultServerConfig seeds provide-shell with auto_start=true
	ctx := context.Background()

	// Baseline: a freshly seeded auto_start session is stopped/disconnected
	// (NewSessionRegistry does not spawn it — the boot step is what does).
	st, err := r.GetSession(ctx, "provide-shell")
	if err != nil {
		t.Fatalf("GetSession: %v", err)
	}
	if st.LifecycleState != server.LifecycleStopped || st.Connected {
		t.Fatalf("pre-boot want stopped/disconnected, got %s/%v", st.LifecycleState, st.Connected)
	}

	// A session without auto_start must be left untouched by the boot step.
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": "manual", "connector_type": "shell"}); err != nil {
		t.Fatalf("create manual: %v", err)
	}

	r.StartAutoStartSessions(ctx)

	st, err = attempted(ctx, r, "provide-shell")
	if err != nil {
		t.Fatalf("GetSession after boot: %v", err)
	}
	if st.LifecycleState != "running" || !st.Connected {
		t.Fatalf("auto_start session: want running/connected, got %s/%v", st.LifecycleState, st.Connected)
	}

	manual, err := r.GetSession(ctx, "manual")
	if err != nil {
		t.Fatalf("GetSession manual: %v", err)
	}
	if manual.LifecycleState != server.LifecycleStopped || manual.Connected {
		t.Fatalf("manual session should stay stopped, got %s/%v", manual.LifecycleState, manual.Connected)
	}
}

func TestRegistryGetDefinitionAndSession(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	if _, ok := r.GetDefinition(ctx, "provide-shell"); !ok {
		t.Fatal("expected definition")
	}
	if _, ok := r.GetDefinition(ctx, "missing"); ok {
		t.Fatal("unexpected definition")
	}
	if _, err := r.GetSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("GetSession: %v", err)
	}
	if _, err := r.GetSession(ctx, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("want ErrSessionNotFound, got %v", err)
	}
}

func TestCreateSessionInternalBypassesEgress(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	// A websocket session with no connector_config.url: the egress chokepoint
	// rejects it, but an inbound tunnel placeholder is server-minted and never
	// dialed, so CreateSessionInternal must skip that check.
	payload := map[string]any{
		"session_id":       "tunnel-x",
		"connector_type":   "websocket",
		"connector_config": map[string]any{"tunnel_type": "terminal"},
	}
	if _, err := r.CreateSession(ctx, payload); err == nil {
		t.Fatal("CreateSession should egress-reject a websocket session with no url")
	}
	st, err := r.CreateSessionInternal(ctx, payload)
	if err != nil {
		t.Fatalf("CreateSessionInternal: %v", err)
	}
	if st.SessionID != "tunnel-x" || st.LifecycleState != server.LifecycleStopped {
		t.Fatalf("unexpected status: %+v", st)
	}
}

func TestRegistryCreateValidation(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()

	if _, err := r.CreateSession(ctx, map[string]any{}); err == nil {
		t.Fatal("expected validation error for missing session_id")
	} else if _, ok := err.(*server.SessionValidationError); !ok {
		t.Fatalf("want SessionValidationError, got %T", err)
	}

	if _, err := r.CreateSession(ctx, map[string]any{"session_id": "bad id!"}); err == nil {
		t.Fatal("expected invalid id error")
	}

	st, err := r.CreateSession(ctx, map[string]any{"session_id": "s1", "connector_type": "telnet"})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	if st.SessionID != "s1" || st.ConnectorType != "telnet" {
		t.Fatalf("unexpected status: %+v", st)
	}
	// Duplicate → conflict.
	if _, err := r.CreateSession(ctx, map[string]any{"session_id": "s1"}); err == nil {
		t.Fatal("expected conflict")
	} else if _, ok := err.(*server.SessionConflictError); !ok {
		t.Fatalf("want SessionConflictError, got %T", err)
	}
}

func TestRegistryCreateDefaults(t *testing.T) {
	r := newTestRegistry(t)
	st, err := r.CreateSession(context.Background(), map[string]any{
		"session_id":       "d1",
		"connector_config": map[string]any{"host": "h"},
	})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	if st.ConnectorType != "shell" || st.InputMode != "open" || st.Visibility != "public" || st.DisplayName != "d1" {
		t.Fatalf("defaults not applied: %+v", st)
	}
}

// Who made a session decides who may use it: a creator that was forgotten could
// not read its own private one.
func TestRegistryCreateKeepsOwnerAndTags(t *testing.T) {
	r := newTestRegistry(t)
	st, err := r.CreateSession(context.Background(), map[string]any{
		"session_id": "mine", "owner": "alice", "visibility": "private", "tags": []any{"x", " y "},
	})
	if err != nil || st.Owner == nil || *st.Owner != "alice" || !slices.Equal(st.Tags, []string{"x", " y "}) {
		t.Fatalf("%+v, %v", st, err)
	}
	def, _ := r.GetDefinition(context.Background(), "mine")
	if def.Owner == nil || *def.Owner != "alice" {
		t.Fatalf("definition %+v", def)
	}
	if st, err = r.CreateSession(context.Background(), map[string]any{"session_id": "ours"}); err != nil ||
		st.Owner != nil || st.Tags == nil || len(st.Tags) != 0 {
		t.Fatalf("%+v, %v", st, err)
	}
}

func TestRegistryUpdate(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	if _, err := r.UpdateSession(ctx, "missing", nil); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("want not found, got %v", err)
	}
	st, err := r.UpdateSession(ctx, "provide-shell", map[string]any{
		"display_name": "Renamed", "input_mode": "hijack", "visibility": "private", "tags": []any{"x", " y "},
	})
	if err != nil {
		t.Fatalf("update: %v", err)
	}
	if st.DisplayName != "Renamed" || st.InputMode != "hijack" || st.Visibility != "private" ||
		!slices.Equal(st.Tags, []string{"x", " y "}) {
		t.Fatalf("update not applied: %+v", st)
	}
	for _, tags := range []any{nil, []any{"x", 7.0}} {
		_, err := r.UpdateSession(ctx, "provide-shell", map[string]any{"display_name": "Half", "tags": tags})
		var invalid *server.SessionValidationError
		if !errors.As(err, &invalid) || invalid.Msg != "tags must be a list of strings" {
			t.Errorf("tags %v: %v", tags, err)
		}
	}
	if st, err = r.UpdateSession(ctx, "provide-shell", map[string]any{"tags": []any{}}); err != nil ||
		st.DisplayName != "Renamed" || len(st.Tags) != 0 {
		t.Errorf("a refused update changed the session, or tags were not cleared: %+v, %v", st, err)
	}
	if _, err := r.UpdateSession(ctx, "provide-shell", map[string]any{"input_mode": "bogus"}); err == nil {
		t.Fatal("expected input_mode validation error")
	}
}

func TestRegistryLifecycleTransitions(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()

	// Start a live (fake) connector.
	st, err := startSession(ctx, r, "provide-shell")
	if err != nil {
		t.Fatalf("start: %v", err)
	}
	if st.LifecycleState != "running" || !st.Connected {
		t.Fatalf("expected running+connected, got %+v", st)
	}
	// Starting again while connected is a no-op returning running.
	if st2, _ := startSession(ctx, r, "provide-shell"); st2.LifecycleState != "running" {
		t.Fatalf("restart-idempotent failed: %+v", st2)
	}

	// Stop transitions to stopped and sets stopped_at.
	st, err = r.StopSession(ctx, "provide-shell")
	if err != nil {
		t.Fatalf("stop: %v", err)
	}
	if st.LifecycleState != "stopped" || st.Connected || st.StoppedAt == nil {
		t.Fatalf("expected stopped, got %+v", st)
	}

	// Restart brings it back.
	if st, err = r.RestartSession(ctx, "provide-shell"); err != nil || st.LifecycleState != "starting" {
		t.Fatalf("restart: %+v, %v", st, err)
	}
	st, _ = attempted(ctx, r, "provide-shell")
	if st.LifecycleState != "running" {
		t.Fatalf("expected running after restart, got %+v", st)
	}
}

func TestRegistryStartErrorAndNoConnector(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()

	_, _ = r.CreateSession(ctx, map[string]any{"session_id": "boom", "connector_type": "boom"})
	st, err := startSession(ctx, r, "boom")
	if err != nil {
		t.Fatalf("start boom: %v", err)
	}
	// A connector that would not dial comes to rest stopped, with last_error
	// saying so — the reference's retry loop breaks out and assigns exactly
	// that. "error" is a state between attempts, not a resting one.
	if st.LifecycleState != server.LifecycleStopped || st.LastError == nil || st.StoppedAt == nil {
		t.Fatalf("expected stopped+lastError+stoppedAt, got %+v", st)
	}

	_, _ = r.CreateSession(ctx, map[string]any{"session_id": "none", "connector_type": "none"})
	st, err = startSession(ctx, r, "none")
	if err != nil {
		t.Fatalf("start none: %v", err)
	}
	if st.LifecycleState != "running" || st.Connected {
		t.Fatalf("expected running+not-connected, got %+v", st)
	}

	if _, err := startSession(ctx, r, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("want not found, got %v", err)
	}
}

func TestRegistryStopRestartSetModeNotFound(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	if _, err := r.StopSession(ctx, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("stop: %v", err)
	}
	if _, err := r.RestartSession(ctx, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("restart: %v", err)
	}
	if _, err := r.SetMode(ctx, "missing", "open"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("setmode: %v", err)
	}
}

func TestRegistrySetModeAndClear(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	if _, err := r.SetMode(ctx, "provide-shell", "bogus"); err == nil {
		t.Fatal("expected invalid mode error")
	}
	st, err := r.SetMode(ctx, "provide-shell", "hijack")
	if err != nil || st.InputMode != "hijack" {
		t.Fatalf("setmode: %v %+v", err, st)
	}
	// Clear with a live session.
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("start: %v", err)
	}
	if _, err := r.ClearSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("clear: %v", err)
	}
	if _, err := r.ClearSession(ctx, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("clear missing: %v", err)
	}
}

func TestRegistryOpaqueAndAnnotate(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()

	if _, err := r.AnalyzeSession(ctx, "missing"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("analyze: %v", err)
	}
	if a, err := r.AnalyzeSession(ctx, "provide-shell"); err != nil || a["session_id"] != "provide-shell" {
		t.Fatalf("analyze: %v %v", err, a)
	}

	// A configured session that nobody has looked at yet.
	if _, seq, err := r.AnnotateSession(ctx, "provide-shell", server.Annotation{}); err != nil || seq != 1 {
		t.Fatalf("annotate before a start: %d, %v", seq, err)
	}

	// With a live connector.
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("start: %v", err)
	}
	ts, seq, err := r.AnnotateSession(ctx, "provide-shell", server.Annotation{Label: "l"})
	if err != nil || seq != 2 || ts <= 0 {
		t.Fatalf("annotate: %v %d %v", ts, seq, err)
	}

	if _, _, err := r.AnnotateSession(ctx, "missing", server.Annotation{}); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("annotate missing: %v", err)
	}
}

func TestRegistryStartDeletedMidConnect(t *testing.T) {
	cfg := serverconfig.DefaultServerConfig()
	r := NewSessionRegistry(cfg)
	ctx := context.Background()
	// The connect hook deletes the entry before returning a live session,
	// simulating a concurrent delete: Start must not resurrect it and must
	// close the orphaned session.
	r.connect = func(_ context.Context, def serverconfig.SessionDefinition) (connectors.Connector, error) {
		_ = r.DeleteSession(ctx, def.SessionID)
		return newFakeConnector(), nil
	}
	if _, err := startSession(ctx, r, "provide-shell"); !errors.Is(err, server.ErrSessionNotFound) {
		t.Fatalf("want ErrSessionNotFound after mid-connect delete, got %v", err)
	}
}

func TestRegistryDelete(t *testing.T) {
	r := newTestRegistry(t)
	ctx := context.Background()
	if _, err := startSession(ctx, r, "provide-shell"); err != nil {
		t.Fatalf("start: %v", err)
	}
	if err := r.DeleteSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("delete: %v", err)
	}
	if _, ok := r.GetDefinition(ctx, "provide-shell"); ok {
		t.Fatal("expected deletion")
	}
	// Idempotent.
	if err := r.DeleteSession(ctx, "provide-shell"); err != nil {
		t.Fatalf("delete idempotent: %v", err)
	}
}
