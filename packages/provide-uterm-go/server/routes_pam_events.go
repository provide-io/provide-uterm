//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

// orText is what the reference has of str(body.get(key) or otherwise).
func orText(body map[string]any, key, otherwise string) string {
	if value := body[key]; deckmux.PythonTruthy(value) {
		return screen.PyStr(value)
	}
	return otherwise
}

// handlePamEvent takes a login or a logout that another server tells of, and makes or
// removes the session that stands for it here. It never passes it on to a relay of its
// own. Port of routes/pam_events.py.
func (s *Server) handlePamEvent(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	if !s.postureCallerPrivileged(p) {
		detailError(w, http.StatusForbidden, "insufficient role privileges")
		return
	}
	if !s.deps.Authz.CanCreateSession(p) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, err := typedObject(r)
	switch {
	case errors.Is(err, errBodyNotUTF8):
		refuseBody(w, err)
		return
	case err != nil || body == nil:
		writeJSON(w, http.StatusBadRequest, map[string]any{"error": "invalid_json"})
		return
	case refusesTenant(w, body):
		return
	}
	event, username, tty := orText(body, "event", ""), orText(body, "username", ""), orText(body, "tty", "")
	switch {
	case event != "open" && event != "close":
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "unknown_event", "event": event})
		return
	case username == "":
		writeJSON(w, http.StatusUnprocessableEntity, map[string]any{"error": "missing_username"})
		return
	}

	id := "pam-" + username + "-" + ttySlug(tty)
	theirs := func() bool {
		login, known := s.deps.Registry.GetDefinition(r.Context(), id)
		return known && s.deps.Authz.Belongs(p, login)
	}
	action := "created"
	if event == "close" {
		action = "deleted"
		if theirs() { // one of another tenant is not there: its login has not ended
			err = s.deps.Registry.DeleteSession(r.Context(), id)
		}
	} else {
		_, err = s.deps.Registry.CreateSession(r.Context(), map[string]any{
			"session_id":       id,
			"display_name":     username + " (" + ttyOrPam(tty) + ")",
			"connector_type":   "shell",
			"connector_config": map[string]any{},
			"input_mode":       "open",
			"auto_start":       false,
			// It ends with the login, not when its last viewer leaves.
			"ephemeral":         false,
			"tags":              []any{"pam", orText(body, "mode", "notify"), username},
			"recording_enabled": false,
			"owner":             username,
			"tenant_id":         nullable(p.TenantID),
			"visibility":        "operator",
		})
		var there *SessionConflictError
		if errors.As(err, &there) && theirs() { // the login is known already
			err = nil
		}
	}
	if err != nil {
		s.writeCreateError(w, err)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "session_id": id, "action": action})
}
