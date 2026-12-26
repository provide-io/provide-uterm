//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// takesConfig is a running connector that answers a new config as it is told.
type takesConfig struct {
	*fakeConnector
	given   []map[string]any
	applies bool
	refuses error
}

func (c *takesConfig) Reconfigure(config map[string]any) (bool, error) {
	c.given = append(c.given, config)
	return c.applies, c.refuses
}

func updated(t *testing.T, r *SessionRegistryImpl, id string, payload map[string]any) *server.SessionStatus {
	t.Helper()
	st, err := r.UpdateSession(context.Background(), id, payload)
	if err != nil {
		t.Fatalf("%v: %v", payload, err)
	}
	return st
}

func plainSession(t *testing.T, r *SessionRegistryImpl, payload map[string]any) {
	t.Helper()
	if _, err := r.CreateSession(context.Background(), payload); err != nil {
		t.Fatal(err)
	}
}

func TestAnUpdateSetsEveryFieldItMay(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	plainSession(t, r, map[string]any{"session_id": "s", "owner": "alice"})
	st := updated(t, r, "s", map[string]any{
		"display_name": "Renamed", "input_mode": "hijack", "visibility": "private", "auto_start": "yes",
		"tags": []any{"a"}, "recording_enabled": float64(1), "owner": "bob",
		"connector_config": map[string]any{"command": "/bin/sh"},
	})
	def, _ := r.GetDefinition(context.Background(), "s")
	if st.DisplayName != "Renamed" || st.InputMode != "hijack" || st.Visibility != "private" || !st.AutoStart ||
		!reflect.DeepEqual(st.Tags, []string{"a"}) || !st.RecordingEnabled || *st.Owner != "bob" || st.ConfigPendingRestart ||
		!reflect.DeepEqual(def.ConnectorConfig, map[string]any{"command": "/bin/sh"}) {
		t.Errorf("status %+v, definition %+v", st, def)
	}
	st = updated(t, r, "s", map[string]any{
		"display_name": nil, "auto_start": false, "recording_enabled": nil, "owner": nil, "connector_config": map[string]any{},
	})
	def, _ = r.GetDefinition(context.Background(), "s")
	if st.DisplayName != "s" || st.AutoStart || st.RecordingEnabled || st.Owner != nil || def.RecordingEnabled != nil ||
		len(def.ConnectorConfig) != 0 {
		t.Errorf("status %+v, definition %+v", st, def)
	}
	if st = updated(t, r, "s", map[string]any{"display_name": ""}); st.DisplayName != "s" {
		t.Errorf("an empty name gives %q", st.DisplayName)
	}
}

// What cannot be changed is passed over, and nothing else is looked at then.
func TestAnUpdateOfNothingItMayChangeReportsTheSession(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	plainSession(t, r, map[string]any{"session_id": "s"})
	st := updated(t, r, "s", map[string]any{"session_id": "other", "connector_type": "ssh", "ephemeral": true})
	def, _ := r.GetDefinition(context.Background(), "s")
	if st.SessionID != "s" || def.ConnectorType != "shell" || def.Ephemeral {
		t.Errorf("status %+v, definition %+v", st, def)
	}
}

func TestARefusedUpdateChangesNothing(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	plainSession(t, r, map[string]any{"session_id": "s"})
	plainSession(t, r, map[string]any{
		"session_id": "remote", "connector_type": "telnet", "connector_config": map[string]any{"host": "192.0.2.1", "port": float64(23)},
	})
	before, _ := r.GetDefinition(context.Background(), "s")
	for _, row := range []struct {
		id, field string
		value     any
		want      string
	}{
		{"s", "display_name", float64(7), "Input should be a valid string"},
		{"s", "owner", true, "Input should be a valid string"},
		{"s", "input_mode", "shared", "Value error, invalid input_mode for s: shared"},
		{"s", "input_mode", nil, "input_mode must be 'open' or 'hijack'"},
		{"s", "auto_start", nil, "Input should be a valid boolean"},
		{"s", "auto_start", "maybe", "Input should be a valid boolean, unable to interpret input"},
		{"s", "recording_enabled", float64(2), "Input should be a valid boolean, unable to interpret input"},
		{"s", "connector_config", []any{}, "connector_config must be an object"},
		{"s", "tags", "a", "tags must be a list of strings"},
		{"remote", "connector_config", map[string]any{"host": "169.254.169.254"}, "metadata"},
	} {
		_, err := r.UpdateSession(context.Background(), row.id, map[string]any{"visibility": "private", "tags": []any{"new"}, row.field: row.value})
		var refusal *server.SessionValidationError
		if !errors.As(err, &refusal) || !strings.Contains(refusal.Msg, row.want) || (row.id == "s" && refusal.Msg != row.want) {
			t.Errorf("%s %v: %v, want %s", row.field, row.value, err, row.want)
		}
	}
	if after, _ := r.GetDefinition(context.Background(), "s"); !reflect.DeepEqual(after, before) {
		t.Errorf("changed to %+v", after)
	}
	if def, _ := r.GetDefinition(context.Background(), "remote"); def.Visibility != "public" || def.ConnectorConfig["host"] != "192.0.2.1" {
		t.Errorf("changed to %+v", def)
	}
}

// A new config is offered to the running connector, which takes it, leaves it
// for the next start, or refuses it before anything is stored.
func TestARunningConnectorIsOfferedItsNewConfig(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	conn := &takesConfig{fakeConnector: newFakeConnector(), applies: true}
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) { return conn, nil }
	plainSession(t, r, map[string]any{"session_id": "s", "connector_type": "pty_capture", "connector_config": map[string]any{"socket_path": "/a"}})
	change := func(path string) map[string]any {
		return map[string]any{"connector_config": map[string]any{"socket_path": path, "socket_mode": float64(511)}, "visibility": "private"}
	}
	if st := updated(t, r, "s", change("/b")); st.ConfigPendingRestart || conn.given != nil {
		t.Errorf("a stopped session: %+v, offered %v", st, conn.given)
	}
	ctx := context.Background()
	if _, err := startSession(ctx, r, "s"); err != nil {
		t.Fatal(err)
	}
	if st := updated(t, r, "s", change("/c")); st.ConfigPendingRestart {
		t.Error("a restart is owed for a config that was applied")
	}
	want := map[string]any{"socket_path": "/c", "socket_mode": r.captureSocketMode}
	if len(conn.given) != 1 || !reflect.DeepEqual(conn.given[0], want) {
		t.Errorf("offered %v, want %v", conn.given, want)
	}
	conn.applies = false
	if st := updated(t, r, "s", change("/d")); !st.ConfigPendingRestart {
		t.Error("no restart is owed for a config that was not applied")
	}
	conn.refuses = errors.New("no such thing")
	_, err := r.UpdateSession(ctx, "s", map[string]any{"connector_config": map[string]any{"socket_path": "/e"}, "visibility": "public"})
	if err == nil || err.Error() != "connector_config rejected: no such thing" {
		t.Errorf("a refused config: %v", err)
	}
	def, _ := r.GetDefinition(ctx, "s")
	if def.ConnectorConfig["socket_path"] != "/d" || def.Visibility != "private" {
		t.Errorf("a refused config was stored: %+v", def)
	}
	st, err := r.RestartSession(ctx, "s")
	if err != nil || st.ConfigPendingRestart {
		t.Errorf("after a restart: %+v, %v", st, err)
	}
}

// Of a connector that takes no config in place, and of one started from the
// config that an update replaced meanwhile, the next start is owed.
func TestARestartIsOwedForAConfigNotRunning(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	ctx := context.Background()
	change := map[string]any{"connector_config": map[string]any{"command": "/bin/sh"}}
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
		updated(t, r, "s", change)
		return newFakeConnector(), nil
	}
	plainSession(t, r, map[string]any{"session_id": "s"})
	for i, want := range []bool{true, false} {
		if _, err := r.RestartSession(ctx, "s"); err != nil {
			t.Fatal(err)
		}
		if st, err := attempted(ctx, r, "s"); err != nil || st.ConfigPendingRestart != want {
			t.Errorf("start %d: %+v, %v", i+1, st, err)
		}
	}
	if st := updated(t, r, "s", change); !st.ConfigPendingRestart {
		t.Error("a connector without Reconfigure is taken to have applied the config")
	}
	// What is stopped owes nothing: the next start reads the stored config.
	if st, err := r.StopSession(ctx, "s"); err != nil || st.ConfigPendingRestart {
		t.Errorf("after a stop: %+v, %v", st, err)
	}
}

func TestAnUpdateOfTheModeReachesTheHubAndTheConnector(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	conn := newFakeConnector()
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) { return conn, nil }
	h := hub.NewTermHub(hub.TermHubConfig{})
	r.SetHubLink(context.Background(), h, "", "")
	attached := hub.NewWorkerTermState()
	attached.WorkerWS, attached.InputMode = stubWorkerWS{}, "open"
	h.Registry.Put("s", attached)
	plainSession(t, r, map[string]any{"session_id": "s"})
	ctx := context.Background()
	if _, err := startSession(ctx, r, "s"); err != nil {
		t.Fatal(err)
	}
	conn.mode = "untouched"
	updated(t, r, "s", map[string]any{"display_name": "Renamed"})
	if conn.mode != "untouched" {
		t.Errorf("a rename put the connector in mode %q", conn.mode)
	}
	if st := updated(t, r, "s", map[string]any{"input_mode": "hijack"}); st.InputMode != "hijack" {
		t.Errorf("status %+v", st)
	}
	if conn.mode != "hijack" {
		t.Errorf("the connector is in mode %q", conn.mode)
	}
	if attached.InputMode != "hijack" {
		t.Errorf("the hub has mode %q", attached.InputMode)
	}
}

// A session that goes while its new target is looked up is not updated.
func TestAnUpdateOfASessionThatGoesMeanwhile(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	plainSession(t, r, map[string]any{"session_id": "s", "connector_type": "telnet", "connector_config": map[string]any{"host": "192.0.2.1", "port": float64(23)}})
	ctx := context.Background()
	r.egress = server.NewEgressGuard(func(context.Context, string) ([]string, error) {
		return []string{"192.0.2.2"}, r.DeleteSession(ctx, "s")
	}, nil)
	_, err := r.UpdateSession(ctx, "s", map[string]any{"connector_config": map[string]any{"host": "terminal.invalid", "port": float64(23)}})
	if !errors.Is(err, server.ErrSessionNotFound) {
		t.Errorf("got %v", err)
	}
}

// Whether a running session records is read when its next connection opens.
func TestAnUpdateOfRecordingCountsFromTheNextConnection(t *testing.T) {
	r := NewSessionRegistry(&serverconfig.UtermServerConfig{})
	r.SetRecording(&fillingStore{}, nil)
	r.connect = func(context.Context, serverconfig.SessionDefinition) (connectors.Connector, error) {
		return newFakeConnector(), nil
	}
	r.SetHubLink(context.Background(), hub.NewTermHub(hub.TermHubConfig{}), "", "")
	plainSession(t, r, map[string]any{"session_id": "s"})
	r.mu.Lock()
	rec := r.recorderFor(r.entries["s"])
	r.mu.Unlock()
	for _, records := range []bool{true, false} {
		updated(t, r, "s", map[string]any{"recording_enabled": records})
		if rec.isEnabled() != records {
			t.Errorf("records %v, want %v", rec.isEnabled(), records)
		}
	}
}
