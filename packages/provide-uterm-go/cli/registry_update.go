//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"cmp"
	"context"
	"slices"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// mutableSessionFields may change after a session was created. The others (its
// id, type and creation time) cannot drift, and are passed over in an update.
var mutableSessionFields = []string{
	"display_name", "input_mode", "visibility", "auto_start", "tags", "recording_enabled", "connector_config", "owner",
}

// unknownInputMode refuses a mode that the session id cannot be put in.
func unknownInputMode(id string, mode any) error {
	return refused("Value error, invalid input_mode for %s: %s", id, screen.PyStr(mode))
}

// updatedDefinition is def with a payload's mutable fields, or the first of them
// that no session can have.
func updatedDefinition(def serverconfig.SessionDefinition, payload map[string]any) (serverconfig.SessionDefinition, error) {
	text := func(field string) (value *string, given bool, err error) {
		raw, given := payload[field]
		if raw == nil {
			return nil, given, nil
		}
		s, isText := raw.(string)
		if !isText {
			err = refused("Input should be a valid string")
		}
		return &s, given, err
	}
	flag := func(field string) (value, given bool, err error) {
		raw, given := payload[field]
		if given {
			value, err = serverconfig.LaxBool(raw)
		}
		return value, given, err
	}
	name, given, err := text("display_name")
	if err != nil {
		return def, err
	}
	if given {
		def.DisplayName = def.SessionID
		if name != nil {
			def.DisplayName = cmp.Or(*name, def.SessionID)
		}
	}
	if config, given := payload["connector_config"].(map[string]any); given {
		def.ConnectorConfig = config
	}
	if mode, given := payload["input_mode"]; given {
		if !knownInputMode(mode) {
			return def, unknownInputMode(def.SessionID, mode)
		}
		def.InputMode = mode.(string)
	}
	starts, given, err := flag("auto_start")
	if err != nil {
		return def, err
	}
	if given {
		def.AutoStart = starts
	}
	if tags, given := server.StringList(payload["tags"]); given {
		def.Tags = tags
	}
	if chosen, given := payload["recording_enabled"]; given {
		def.RecordingEnabled = nil
		if chosen != nil {
			records, _, err := flag("recording_enabled")
			if err != nil {
				return def, err
			}
			def.RecordingEnabled = &records
		}
	}
	owner, given, err := text("owner")
	if err != nil {
		return def, err
	}
	if given {
		def.Owner = owner
	}
	if visibility, given := payload["visibility"]; given {
		if !knownVisibility(visibility) {
			return def, refused("Value error, invalid visibility for %s: %s", def.SessionID, screen.PyRepr(visibility))
		}
		def.Visibility = visibility.(string)
	}
	if err := def.NormalizeExternal(); err != nil {
		return def, refused("%s", err)
	}
	return def, nil
}

// UpdateSession applies the mutable fields of payload, all of them or none.
// Unknown id → 404. connector_config is replaced whole; its target is checked as
// a create's is, also when the update leaves it alone, and it is offered to the
// running connector before anything is stored. Port of update_session.
func (r *SessionRegistryImpl) UpdateSession(ctx context.Context, id string, payload map[string]any) (*server.SessionStatus, error) {
	if err := unusableSessionField(payload); err != nil {
		return nil, err
	}
	r.mu.Lock()
	e, ok := r.entries[id]
	if !ok {
		r.mu.Unlock()
		return nil, server.ErrSessionNotFound
	}
	if !slices.ContainsFunc(mutableSessionFields, func(field string) bool { _, given := payload[field]; return given }) {
		defer r.mu.Unlock()
		return r.snapshotStatus(e), nil
	}
	def, err := updatedDefinition(e.def, payload)
	// The check may look the target up: never under the lock.
	r.mu.Unlock()
	if err == nil {
		err = r.egress.AssertSessionEgressAllowed(ctx, def.ConnectorType, def.ConnectorConfig, r.blocksPrivate(def.ConnectorConfig))
	}
	if err != nil {
		return nil, refused("%s", err)
	}
	st, flush, err := r.commitUpdate(e, payload)
	if err != nil {
		return nil, err
	}
	if flush != nil {
		flush()
	}
	if _, given := payload["input_mode"]; given {
		r.syncHubInputMode(ctx, id, def.InputMode)
	}
	return st, nil
}

// commitUpdate applies a payload found usable to e, unless its session is gone
// or its running connector refuses the config, and returns what writes the
// change to disk, nil for nothing.
func (r *SessionRegistryImpl) commitUpdate(
	e *sessionEntry, payload map[string]any,
) (st *server.SessionStatus, flush func(), err error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.entries[e.def.SessionID] != e {
		return nil, nil, server.ErrSessionNotFound
	}
	// Of the session as it is by now, which another update may have changed.
	def, _ := updatedDefinition(e.def, payload)
	if _, given := payload["connector_config"]; given && e.conn != nil {
		applied := false
		if running, can := e.conn.(connectors.Reconfigurer); can {
			applied, err = running.Reconfigure(withCaptureSocketMode(def, r.captureSocketMode).ConnectorConfig)
			if err != nil {
				return nil, nil, refused("connector_config rejected: %s", err)
			}
		}
		e.restartOwed = !applied
	}
	e.def = def
	if _, given := payload["input_mode"]; given {
		setModeLocked(e, def.InputMode)
	}
	if e.recorder != nil {
		// Read when the next connection opens its recording.
		e.recorder.setEnabled(r.recordingEnabled(def))
	}
	_, moved := payload["owner"]
	if _, shown := payload["visibility"]; (moved || shown) && r.hub != nil {
		r.hub.Registry.SessionChanged(def.SessionID)
	}
	return r.snapshotStatus(e), r.setDefinitionLocked(e), nil
}
