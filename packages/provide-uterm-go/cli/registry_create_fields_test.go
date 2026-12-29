//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/recording"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

// What a create asks for that no session can be is refused in the reference's
// words, and leaves nothing.
func TestCreateRefusesWhatNoSessionCanBe(t *testing.T) {
	r := newTestRegistry(t)
	types := "['" + strings.Join(connectors.RegisteredTypes(), "', '") + "']"
	long := strings.Repeat("a", sessionid.MaxBytes+1)
	for _, row := range []struct {
		field string
		value any
		want  string
	}{
		{"session_id", nil, "session_id is required"},
		{"session_id", "", `session_id must match ^[\w\-]+$, got: ''`},
		{"session_id", "a b", `session_id must match ^[\w\-]+$, got: 'a b'`},
		{"session_id", long, "session_id must be at most 200 bytes (UTF-8), got: '" + long + "'"},
		{"connector_type", "gopher", "connector_type must be one of " + types + ", got: 'gopher'"},
		{"connector_type", "", "connector_type must be one of " + types + ", got: ''"},
		{"connector_type", nil, "connector_type must be one of " + types + ", got: 'None'"},
		{"input_mode", "shared", "input_mode must be 'open' or 'hijack', got: 'shared'"},
		{"input_mode", "", "input_mode must be 'open' or 'hijack', got: ''"},
	} {
		payload := map[string]any{"session_id": "refused"}
		payload[row.field] = row.value
		_, err := r.CreateSession(context.Background(), payload)
		var invalid *server.SessionValidationError
		if !errors.As(err, &invalid) || invalid.Msg != row.want {
			t.Errorf("%s=%v: %v, want %s", row.field, row.value, err, row.want)
		}
	}
	if _, exists := r.GetDefinition(context.Background(), "refused"); exists {
		t.Error("a refused create left a session")
	}
}

// Flags are read as the reference's bool() reads them, and text as its str().
func TestCreateReadsWhatAFieldAmountsTo(t *testing.T) {
	r := newTestRegistry(t)
	for i, row := range []struct {
		value any
		set   bool
	}{
		{true, true}, {"no", true}, {1.0, true}, {[]any{0}, true}, {map[string]any{"a": 1}, true},
		{false, false}, {"", false}, {0.0, false}, {[]any{}, false}, {map[string]any{}, false}, {nil, false},
	} {
		id := "s" + string(rune('a'+i))
		if _, err := r.CreateSession(context.Background(), map[string]any{
			"session_id": id, "ephemeral": row.value, "recording_enabled": row.value, "display_name": 7.0, "owner": true,
		}); err != nil {
			t.Fatal(err)
		}
		def, _ := r.GetDefinition(context.Background(), id)
		if def.Ephemeral != row.set || (def.RecordingEnabled != nil) != (row.value != nil) ||
			(def.RecordingEnabled != nil && *def.RecordingEnabled != row.set) {
			t.Errorf("%v: ephemeral %v, recording %v", row.value, def.Ephemeral, def.RecordingEnabled)
		}
		if def.DisplayName != "7" || def.Owner == nil || *def.Owner != "True" {
			t.Errorf("named %q, owned by %v", def.DisplayName, def.Owner)
		}
	}
}

// server.max_sessions is how many sessions there can be, configured ones
// included, however they come to be.
func TestCreateStopsAtTheSessionLimit(t *testing.T) {
	limit := 2
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{
		Server:   serverconfig.ServerBindConfig{MaxSessions: &limit},
		Sessions: []serverconfig.SessionDefinition{{SessionID: "configured", ConnectorType: "shell"}},
	})
	create := func(id string) error {
		_, err := r.CreateSession(context.Background(), map[string]any{"session_id": id})
		return err
	}
	full := func(err error) {
		t.Helper()
		var conflict *server.SessionConflictError
		if !errors.As(err, &conflict) || conflict.Msg != "session limit reached: max_sessions=2" {
			t.Errorf("past the limit: %v", err)
		}
	}
	// Filled while this one still waits for its recording to be retired.
	store := &fillingStore{fill: func() {
		if err := create("second"); err != nil {
			t.Error(err)
		}
	}}
	r.SetRecording(store, nil)
	full(create("overtaken"))
	full(create("third"))
	if err := r.DeleteSession(context.Background(), "second"); err != nil {
		t.Fatal(err)
	}
	if err := create("third"); err != nil {
		t.Errorf("below the limit again: %v", err)
	}
}

// fillingStore calls fill once, while it retires what a new session's name left.
type fillingStore struct {
	recording.Store
	fill func()
}

func (s *fillingStore) RetireSession(string) error {
	if fill := s.fill; fill != nil {
		s.fill = nil
		fill()
	}
	return nil
}

func shortGrace(t *testing.T) {
	t.Helper()
	saved := emptySessionGrace
	t.Cleanup(func() { emptySessionGrace = saved })
	emptySessionGrace = 30 * time.Millisecond
}

// An ephemeral session goes when its last viewer has, and no other does.
func TestAnEphemeralSessionGoesWithItsLastViewer(t *testing.T) {
	if emptySessionGrace != 5*time.Second {
		t.Errorf("the grace is %v", emptySessionGrace)
	}
	shortGrace(t)
	b := buildForRateLimits(t, nil)
	defer b.hub.Shutdown()
	ctx := context.Background()
	for id, ephemeral := range map[string]bool{"passing": true, "watched": true, "lasting": false} {
		if _, err := b.registry.CreateSession(ctx, map[string]any{"session_id": id, "ephemeral": ephemeral}); err != nil {
			t.Fatal(err)
		}
		viewer := &wiringConn{}
		if _, err := b.hub.RegisterBrowser(ctx, id, viewer, "viewer", false); err != nil {
			t.Fatal(err)
		}
		if id == "watched" {
			if _, err := b.hub.RegisterBrowser(ctx, id, &wiringConn{}, "viewer", false); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := b.hub.CleanupBrowserDisconnect(ctx, id, viewer, false); err != nil {
			t.Fatal(err)
		}
	}
	known := func(id string) bool { _, ok := b.registry.GetDefinition(ctx, id); return ok }
	for deadline := time.Now().Add(5 * time.Second); known("passing") && time.Now().Before(deadline); {
		time.Sleep(5 * time.Millisecond)
	}
	if known("passing") || !known("watched") || !known("lasting") {
		t.Errorf("left: passing %v, watched %v, lasting %v", known("passing"), known("watched"), known("lasting"))
	}
}

// Nothing goes for a viewer that is back within the grace, for a session that
// took the name of the one left, or for a server that is stopping.
func TestAnEphemeralSessionThatStays(t *testing.T) {
	shortGrace(t)
	ctx := context.Background()
	h := hub.NewTermHub(hub.TermHubConfig{})
	r := newTestRegistry(t)
	r.SetHubLink(ctx, h, "", "")
	create := func(id string) {
		if _, err := r.CreateSession(ctx, map[string]any{"session_id": id, "ephemeral": true}); err != nil {
			t.Fatal(err)
		}
	}
	for _, id := range []string{"back", "again", "stopping"} {
		create(id)
	}
	if err := r.RemoveIfDeserted(ctx, "unknown"); err != nil {
		t.Errorf("an unknown session: %v", err)
	}
	if _, err := h.RegisterBrowser(ctx, "back", &wiringConn{}, "viewer", false); err != nil {
		t.Fatal(err)
	}
	if err := r.RemoveIfDeserted(ctx, "back"); err != nil {
		t.Error(err)
	}
	emptySessionGrace = 200 * time.Millisecond
	left := make(chan error)
	go func() { left <- r.RemoveIfDeserted(ctx, "again") }()
	time.Sleep(50 * time.Millisecond)
	if err := r.DeleteSession(ctx, "again"); err != nil {
		t.Fatal(err)
	}
	create("again")
	if err := <-left; err != nil {
		t.Error(err)
	}
	stopped, stop := context.WithCancel(ctx)
	stop()
	if err := r.RemoveIfDeserted(stopped, "stopping"); !errors.Is(err, context.Canceled) {
		t.Errorf("while stopping: %v", err)
	}
	for _, id := range []string{"back", "again", "stopping"} {
		if _, ok := r.GetDefinition(ctx, id); !ok {
			t.Errorf("%s is gone", id)
		}
	}
}
