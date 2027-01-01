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
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/server"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

// The values of two fields, as a refusal names them.
const (
	inputModes   = "'open' or 'hijack'"
	visibilities = "'public', 'operator', or 'private'"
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
	for _, field := range []struct{ name, values string }{{"input_mode", inputModes}, {"visibility", visibilities}} {
		if value, given := payload[field.name]; given {
			if _, isText := value.(string); !isText {
				return refused("%s must be %s", field.name, field.values)
			}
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
		return screen.PyStr(value)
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
		AutoTransferIdleS:      30,
		KeystrokeQueue:         "display",
		KeystrokeReplayConfirm: true,
	}
	if err := deckOptions(&def, payload); err != nil {
		return def, err
	}
	if payload["session_id"] == nil {
		return def, refused("session_id is required")
	}
	id := screen.PyStr(payload["session_id"])
	quoted := screen.PyRepr(id)
	if !sessionid.IsText(id) {
		return def, refused(`session_id must match ^[\w\-]+$, got: %s`, quoted)
	}
	if len(id) > sessionid.MaxBytes {
		return def, refused("session_id must be at most %d bytes (UTF-8), got: %s", sessionid.MaxBytes, quoted)
	}
	if known := connectors.RegisteredTypes(); def.ConnectorType != "external" && !slices.Contains(known, def.ConnectorType) {
		return def, refused("connector_type must be one of ['%s'], got: %s",
			strings.Join(known, "', '"), screen.PyRepr(def.ConnectorType))
	}
	if err := unusableSessionField(payload); err != nil {
		return def, err
	}
	if !knownInputMode(def.InputMode) {
		return def, refused("input_mode must be %s, got: %s", inputModes, screen.PyRepr(def.InputMode))
	}
	if !knownVisibility(def.Visibility) {
		return def, refused("visibility must be %s, got: %s", visibilities, screen.PyRepr(def.Visibility))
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
		name := screen.PyStr(owner)
		def.Owner = &name
	}
	if tenant, given := payload["tenant_id"].(string); given {
		def.TenantID = &tenant
	}
	// Per-session override of recording.enabled_by_default; absent means
	// "use the default", as the reference's recording_enabled: bool | None.
	if chosen, given := payload["recording_enabled"]; given && chosen != nil {
		records := truthy(chosen)
		def.RecordingEnabled = &records
	}
	if err := def.NormalizeExternal(); err != nil {
		return def, refused("%s", err)
	}
	return def, nil
}

func deckOptions(def *serverconfig.SessionDefinition, payload map[string]any) error {
	for _, field := range []struct {
		name   string
		target *bool
	}{{"presence", &def.Presence}, {"keystroke_replay_confirm", &def.KeystrokeReplayConfirm}} {
		if value, given := payload[field.name]; given {
			flag, ok := value.(bool)
			if !ok {
				return refused("%s must be a boolean", field.name)
			}
			*field.target = flag
		}
	}
	if value, given := payload["keystroke_queue"]; given {
		mode, _ := value.(string)
		if mode != "display" && mode != "replay" {
			return refused("keystroke_queue must be 'display' or 'replay'")
		}
		def.KeystrokeQueue = mode
	}
	if value, given := payload["auto_transfer_idle_s"]; given {
		n, err := serverconfig.LaxInt(value)
		switch value.(type) {
		case int, int64, float64:
			if err == "" && n >= 0 {
				def.AutoTransferIdleS = int(n)
				return nil
			}
		}
		return refused("auto_transfer_idle_s must be a non-negative integer")
	}
	return nil
}
