//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"cmp"
	"fmt"
	"reflect"
	"slices"
	"strings"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/connectors"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// unusableSessionField says which field of a session body has a type no session
// can hold, nil if none. Port of unusable_session_field.
func unusableSessionField(payload map[string]any) error {
	if config, given := payload["connector_config"]; given {
		if _, isObject := config.(map[string]any); !isObject {
			return &server.SessionValidationError{Msg: "connector_config must be an object"}
		}
	}
	if tags, given := payload["tags"]; given {
		if _, isList := server.StringList(tags); !isList {
			return &server.SessionValidationError{Msg: "tags must be a list of strings"}
		}
	}
	return nil
}

// knownInputMode reports whether value is an input mode a session can be in.
func knownInputMode(value any) bool { return value == "open" || value == "hijack" }

// knownVisibility reports whether value is a visibility a session can have.
func knownVisibility(value any) bool {
	return value == "public" || value == "operator" || value == "private"
}

// refused is a payload that no session can be made of.
func refused(format string, args ...any) error {
	return &server.SessionValidationError{Msg: fmt.Sprintf(format, args...)}
}

// textOr is a payload's field as text, or fallback when it has none.
func textOr(payload map[string]any, field, fallback string) string {
	if value, given := payload[field]; given {
		return server.PythonStr(value)
	}
	return fallback
}

// truthy reports what the reference's bool() makes of a decoded JSON value.
func truthy(value any) bool {
	switch v := reflect.ValueOf(value); v.Kind() {
	case reflect.Invalid:
		return false
	case reflect.Map, reflect.Slice:
		return v.Len() > 0
	default:
		return !v.IsZero()
	}
}

// definitionFromPayload builds a SessionDefinition from a create payload,
// applying the same rules as the reference's _validate_create_payload. A payload
// that names no visibility takes defaultVisibility.
func definitionFromPayload(payload map[string]any, defaultVisibility string) (serverconfig.SessionDefinition, error) {
	def := serverconfig.SessionDefinition{
		ConnectorType: textOr(payload, "connector_type", "shell"),
		InputMode:     textOr(payload, "input_mode", "open"),
		Visibility:    textOr(payload, "visibility", defaultVisibility),
		AutoStart:     truthy(payload["auto_start"]),
		Ephemeral:     truthy(payload["ephemeral"]),
		CreatedAt:     time.Now().UTC(),
		// The model's defaults, which a kept capture session's file carries
		// and its reader requires.
		AutoTransferIdleS: 30,
		KeystrokeQueue:    "display",
	}
	if payload["session_id"] == nil {
		return def, refused("session_id is required")
	}
	id := server.PythonStr(payload["session_id"])
	quoted := server.PythonRepr(id)
	if !sessionIDValid(id) {
		return def, refused(`session_id must match ^[\w\-]+$, got: %s`, quoted)
	}
	if len(id) > serverconfig.MaxSessionIDBytes {
		return def, refused("session_id must be at most %d bytes (UTF-8), got: %s", serverconfig.MaxSessionIDBytes, quoted)
	}
	if known := connectors.RegisteredTypes(); !slices.Contains(known, def.ConnectorType) {
		return def, refused("connector_type must be one of ['%s'], got: %s",
			strings.Join(known, "', '"), server.PythonRepr(def.ConnectorType))
	}
	if err := unusableSessionField(payload); err != nil {
		return def, err
	}
	if !knownInputMode(def.InputMode) {
		return def, refused("input_mode must be 'open' or 'hijack', got: %s", server.PythonRepr(def.InputMode))
	}
	if !knownVisibility(def.Visibility) {
		return def, refused("visibility must be 'public', 'operator', or 'private', got: %s", server.PythonRepr(def.Visibility))
	}
	def.SessionID, def.DisplayName = id, cmp.Or(textOr(payload, "display_name", id), id)
	def.ConnectorConfig, _ = payload["connector_config"].(map[string]any)
	if def.ConnectorConfig == nil {
		def.ConnectorConfig = map[string]any{}
	}
	def.Tags, _ = server.StringList(payload["tags"])
	if def.Tags == nil {
		def.Tags = []string{}
	}
	if owner, given := payload["owner"]; given && owner != nil {
		name := server.PythonStr(owner)
		def.Owner = &name
	}
	// Per-session override of recording.enabled_by_default; absent means
	// "use the default", as the reference's recording_enabled: bool | None.
	if chosen, given := payload["recording_enabled"]; given && chosen != nil {
		records := truthy(chosen)
		def.RecordingEnabled = &records
	}
	return def, nil
}

// sessionIDValid mirrors the ^[\w\-]+$ constraint without pulling in the
// unexported serverconfig validator.
func sessionIDValid(id string) bool {
	if id == "" {
		return false
	}
	for _, c := range id {
		// The accepted classes are one boolean statement rather than a switch
		// with an empty arm: Go's cover tool instruments case BODIES, not case
		// expressions, so in switch form every comparison here lands outside any
		// covered block and the mutation gate reports it NOT COVERED —
		// unkillable by any test. As an assignment the comparisons sit inside a
		// covered block, so the boundary mutants are reachable and killed by
		// TestSessionIDValidCharsetBoundaries.
		allowed := c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || c == '_' || c == '-'
		if !allowed {
			return false
		}
	}
	return true
}
