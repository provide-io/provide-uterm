//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package cli

import (
	"fmt"
	"time"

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

// knownVisibility reports whether value is a visibility a session can have.
func knownVisibility(value any) bool {
	return value == "public" || value == "operator" || value == "private"
}

// definitionFromPayload builds a SessionDefinition from a create payload,
// applying the same required/enum rules the Python model enforces. A payload
// that names no visibility takes defaultVisibility.
func definitionFromPayload(payload map[string]any, defaultVisibility string) (serverconfig.SessionDefinition, error) {
	id, _ := payload["session_id"].(string)
	if id == "" {
		return serverconfig.SessionDefinition{}, &server.SessionValidationError{Msg: "session_id is required"}
	}
	if !sessionIDValid(id) {
		return serverconfig.SessionDefinition{}, &server.SessionValidationError{Msg: "session_id must match ^[\\w\\-]+$"}
	}
	if len(id) > serverconfig.MaxSessionIDBytes {
		return serverconfig.SessionDefinition{}, &server.SessionValidationError{
			Msg: fmt.Sprintf("session_id must be at most %d bytes (UTF-8)", serverconfig.MaxSessionIDBytes),
		}
	}
	if err := unusableSessionField(payload); err != nil {
		return serverconfig.SessionDefinition{}, err
	}
	connType, _ := payload["connector_type"].(string)
	if connType == "" {
		connType = "shell"
	}
	inputMode, _ := payload["input_mode"].(string)
	if inputMode == "" {
		inputMode = "open"
	}
	visibility, given := payload["visibility"]
	if !given {
		visibility = defaultVisibility
	}
	if !knownVisibility(visibility) {
		return serverconfig.SessionDefinition{}, &server.SessionValidationError{
			Msg: "visibility must be 'public', 'operator', or 'private', got: " + server.PythonRepr(server.PythonStr(visibility)),
		}
	}
	display, _ := payload["display_name"].(string)
	if display == "" {
		display = id
	}
	cc, _ := payload["connector_config"].(map[string]any)
	if cc == nil {
		cc = map[string]any{}
	}
	tags, isList := server.StringList(payload["tags"])
	if !isList {
		tags = []string{}
	}
	def := serverconfig.SessionDefinition{
		SessionID:       id,
		DisplayName:     display,
		ConnectorType:   connType,
		ConnectorConfig: cc,
		InputMode:       inputMode,
		Visibility:      visibility.(string),
		Tags:            tags,
		CreatedAt:       time.Now().UTC(),
		// The model's defaults, which a kept capture session's file carries
		// and its reader requires.
		AutoTransferIdleS: 30,
		KeystrokeQueue:    "display",
	}
	// Per-session override of recording.enabled_by_default; absent means
	// "use the default", as the reference's recording_enabled: bool | None.
	if owner, ok := payload["owner"].(string); ok {
		def.Owner = &owner
	}
	if v, ok := payload["recording_enabled"].(bool); ok {
		def.RecordingEnabled = &v
	}
	def.AutoStart, _ = payload["auto_start"].(bool)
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
