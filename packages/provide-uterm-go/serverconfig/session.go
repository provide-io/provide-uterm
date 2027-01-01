//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package serverconfig

import (
	"cmp"
	"fmt"
	"maps"
	"reflect"
	"slices"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

// SessionDefinition ports config_schema_session.SessionDefinition — the
// config-backed definition for a named hosted terminal session.
type SessionDefinition struct {
	SessionID        string         `json:"session_id" required:"yes"`
	DisplayName      string         `json:"display_name"`
	ConnectorType    string         `json:"connector_type"`
	ConnectorConfig  map[string]any `json:"connector_config"`
	InputMode        string         `json:"input_mode"`
	AutoStart        bool           `json:"auto_start"`
	Tags             []string       `json:"tags"`
	RecordingEnabled *bool          `json:"recording_enabled"`
	CreatedAt        time.Time      `json:"created_at"`
	Owner            *string        `json:"owner"`
	// TenantID is whose the session is: people of another tenant do not reach it, and an
	// owner is somebody of this one. Without it, it belongs to no tenant.
	TenantID               *string `json:"tenant_id"`
	Visibility             string  `json:"visibility"`
	Ephemeral              bool    `json:"ephemeral"`
	Presence               bool    `json:"presence"`
	AutoTransferIdleS      int     `json:"auto_transfer_idle_s"`
	KeystrokeReplayConfirm bool    `json:"keystroke_replay_confirm"`
	KeystrokeQueue         string  `json:"keystroke_queue"`
}

// PlainSession is what a [[sessions]] entry is that says nothing.
func PlainSession() SessionDefinition {
	return SessionDefinition{
		InputMode:              "open",
		AutoStart:              true,
		Tags:                   []string{},
		CreatedAt:              time.Now().UTC(),
		Visibility:             "public",
		AutoTransferIdleS:      30,
		KeystrokeQueue:         "display",
		KeystrokeReplayConfirm: true,
		ConnectorType:          "shell",
	}
}

// newDefaultShellSession mirrors the provide-shell default session.
func newDefaultShellSession() SessionDefinition {
	return SessionDefinition{
		SessionID:              "provide-shell",
		DisplayName:            "ushell",
		ConnectorType:          "shell",
		ConnectorConfig:        map[string]any{},
		InputMode:              "open",
		AutoStart:              true,
		Tags:                   []string{"shell", "reference"},
		CreatedAt:              time.Now().UTC(),
		Visibility:             "public",
		AutoTransferIdleS:      30,
		KeystrokeQueue:         "display",
		KeystrokeReplayConfirm: true,
	}
}

// sessionKnownFields lists the model field names (config_schema_session
// model_fields) used to separate connector_config extras.
var sessionKnownFields = map[string]struct{}{
	"session_id": {}, "display_name": {}, "connector_type": {}, "connector_config": {},
	"input_mode": {}, "auto_start": {}, "tags": {}, "recording_enabled": {},
	"created_at": {}, "owner": {}, "tenant_id": {}, "visibility": {}, "ephemeral": {}, "presence": {},
	"auto_transfer_idle_s": {}, "keystroke_queue": {}, "keystroke_replay_confirm": {},
}

// sessionFromMapping validates + builds a SessionDefinition from a decoded
// mapping, reproducing SessionDefinition's model/field validators exactly:
// the before-validator collects unknown keys into connector_config and
// defaults display_name to session_id; the field validators enforce
// session_id/input_mode/visibility/connector_type. at is what the entry is
// called in an error.
func sessionFromMapping(value map[string]any, at string) (SessionDefinition, error) {
	data, err := collectConnectorConfig(value, at)
	if err != nil {
		return SessionDefinition{}, err
	}
	sd := PlainSession()
	// These two are looked at before their type is.
	inputMode, setsInputMode := data["input_mode"]
	visibility, setsVisibility := data["visibility"]
	delete(data, "input_mode")
	delete(data, "visibility")
	if err := setFields(reflect.ValueOf(&sd).Elem(), data, at+"."); err != nil {
		return SessionDefinition{}, err
	}

	if sd.SessionID, err = validateSessionID(sd.SessionID); err != nil {
		return SessionDefinition{}, err
	}
	if sd.TenantID, err = identity.ConfiguredTenant(identity.Text(sd.TenantID)); err != nil {
		return SessionDefinition{}, err
	}
	if sd.ConnectorType, err = validateConnectorType(sd.ConnectorType, sd.SessionID); err != nil {
		return SessionDefinition{}, err
	}
	sd.DisplayName = validateDisplayName(sd.DisplayName, sd.SessionID)
	if setsInputMode {
		if sd.InputMode, err = validateInputMode(inputMode, sd.SessionID); err != nil {
			return SessionDefinition{}, err
		}
	}
	if setsVisibility {
		if sd.Visibility, err = validateVisibility(visibility, sd.SessionID); err != nil {
			return SessionDefinition{}, err
		}
	}
	if !inSet(sd.KeystrokeQueue, "display", "replay") {
		return SessionDefinition{}, literalError(at+".keystroke_queue", "display", "replay")
	}
	if err := sd.NormalizeExternal(); err != nil {
		return SessionDefinition{}, err
	}
	return sd, nil
}

// collectConnectorConfig mirrors _collect_connector_config: unknown top-level
// keys are moved into connector_config, and a null display_name is none.
func collectConnectorConfig(value map[string]any, at string) (map[string]any, error) {
	config := map[string]any{}
	if given, ok := value["connector_config"]; ok {
		table, ok := given.(map[string]any)
		if !ok {
			return nil, settingError(at+".connector_config", "Input should be a valid dictionary")
		}
		config = maps.Clone(table)
	}
	data := map[string]any{"connector_config": config}
	for key, v := range value {
		if _, known := sessionKnownFields[key]; !known {
			config[key] = v
		} else if key != "connector_config" && (key != "display_name" || v != nil) {
			data[key] = v
		}
	}
	return data, nil
}

func validateSessionID(value string) (string, error) {
	sid := trimSpace(value)
	if sid == "" {
		return "", fmt.Errorf("session_id is required for each [[sessions]] entry")
	}
	if !sessionid.IsText(sid) {
		return "", fmt.Errorf("session_id must match ^[\\w\\-]+$, got: %s", screen.PyStrRepr(sid))
	}
	if len(sid) > sessionid.MaxBytes {
		return "", fmt.Errorf("session_id must be at most %d bytes (UTF-8), got: %s", sessionid.MaxBytes, screen.PyStrRepr(sid))
	}
	return sid, nil
}

// validateConnectorType trims value and refuses a kind that there is none of. The
// reference takes any until the first connector is registered; here all always are.
func validateConnectorType(value, sessionID string) (string, error) {
	ct := cmp.Or(trimSpace(value), "shell")
	known := slices.Concat(slices.Collect(maps.Keys(ServerBuiltinConnectorTypes)), slices.Collect(maps.Keys(HostConnectorTypes)))
	if slices.Contains(known, ct) {
		return ct, nil
	}
	slices.Sort(known)
	return "", fmt.Errorf("invalid connector_type for %s: %s — must be one of ['%s']",
		screen.PyStrRepr(cmp.Or(sessionID, "<unknown>")), screen.PyStrRepr(ct), strings.Join(known, "', '"))
}

func validateDisplayName(value, sessionID string) string {
	if value == "" {
		return sessionID
	}
	return value
}

func validateInputMode(value any, sessionID string) (string, error) {
	mode := screen.PyStr(value)
	if mode != "hijack" && mode != "open" {
		label := sessionID
		if label == "" {
			label = "<unknown>"
		}
		return "", fmt.Errorf("invalid input_mode for %s: %s", label, mode)
	}
	return mode, nil
}

func validateVisibility(value any, sessionID string) (string, error) {
	s, _ := value.(string)
	if s != "public" && s != "operator" && s != "private" {
		label := sessionID
		if label == "" {
			label = "<unknown>"
		}
		return "", fmt.Errorf("invalid visibility for %s: %s", label, screen.PyRepr(value))
	}
	return s, nil
}
