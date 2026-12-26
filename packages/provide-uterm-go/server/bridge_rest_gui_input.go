//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// leasedGraphicalSession returns the caller's lease and the graphical session it
// covers, or writes the refusal. Reading the console and driving it are both
// bound to the principal the lease was acquired by, not to whoever knows its
// id; a lease nobody in particular acquired binds nobody. Port of
// _leased_graphical_session.
func (s *Server) leasedGraphicalSession(
	w http.ResponseWriter, r *http.Request, workerID, hijackID string, kind hubAuthKind,
) (*hub.HijackSession, gui.GraphicalSession, bool) {
	if !s.authorizeHubRoute(w, r, workerID, kind) {
		return nil, nil, false
	}
	hs, _ := s.deps.Hub.GetRestSession(r.Context(), workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return nil, nil, false
	}
	if hs.AcquiredBy != nil && *hs.AcquiredBy != identityOf(principalOf(r)) {
		bridgeError(w, http.StatusForbidden, "hijack lease not owned by caller")
		return nil, nil, false
	}
	console := s.deps.Hub.Registry.Console(workerID)
	if console == nil {
		bridgeError(w, http.StatusNotFound, "No graphical session attached.")
		return nil, nil, false
	}
	return hs, console, true
}

func (s *Server) handleHijackGUIClick(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	sess, ok := s.requireGraphicalSession(w, r, workerID, hijackID)
	if !ok {
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	x := readCoordinate(body, "x")
	y := readCoordinate(body, "y")
	button := stringField(body, "button")
	var mask uint8
	switch button {
	case "left", "":
		mask = 1
	case "middle":
		mask = 2
	case "right":
		mask = 4
	default:
		bridgeError(w, http.StatusUnprocessableEntity, "invalid button: must be left, middle, or right")
		return
	}
	if err := sess.InjectPointer(x, y, mask); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_click_failed", err, "worker_id", workerID)
		return
	}
	if err := sess.InjectPointer(x, y, 0); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_click_failed", err, "worker_id", workerID)
		return
	}
	s.leaseUsed(r, workerID, hijackID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

func (s *Server) handleHijackGUIType(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	sess, ok := s.requireGraphicalSession(w, r, workerID, hijackID)
	if !ok {
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	text := stringField(body, "text")
	for _, r := range text {
		// Basic uint32 translation for standard ASCII
		if err := sess.InjectKey(uint32(r), true); err != nil {
			s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_type_failed", err, "worker_id", workerID)
			return
		}
		if err := sess.InjectKey(uint32(r), false); err != nil {
			s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_type_failed", err, "worker_id", workerID)
			return
		}
	}
	s.leaseUsed(r, workerID, hijackID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

func (s *Server) handleHijackGUIKey(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	sess, ok := s.requireGraphicalSession(w, r, workerID, hijackID)
	if !ok {
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	keyName := stringField(body, "key_name")
	var sym uint32
	switch keyName {
	case "Enter":
		sym = 0xFF0D
	case "Tab":
		sym = 0xFF09
	case "Esc":
		sym = 0xFF1B
	case "Backspace":
		sym = 0xFF08
	case "Up":
		sym = 0xFF52
	case "Down":
		sym = 0xFF54
	case "Left":
		sym = 0xFF51
	case "Right":
		sym = 0xFF53
	default:
		sym = 0
	}
	if err := sess.InjectKey(sym, true); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_key_failed", err, "worker_id", workerID)
		return
	}
	if err := sess.InjectKey(sym, false); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_key_failed", err, "worker_id", workerID)
		return
	}
	s.leaseUsed(r, workerID, hijackID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

func (s *Server) handleHijackGUIDrag(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	sess, ok := s.requireGraphicalSession(w, r, workerID, hijackID)
	if !ok {
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	startX := readCoordinate(body, "start_x")
	startY := readCoordinate(body, "start_y")
	endX := readCoordinate(body, "end_x")
	endY := readCoordinate(body, "end_y")
	if err := sess.InjectPointer(startX, startY, 1); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_drag_failed", err, "worker_id", workerID)
		return
	}
	if err := sess.InjectPointer(endX, endY, 1); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_drag_failed", err, "worker_id", workerID)
		return
	}
	if err := sess.InjectPointer(endX, endY, 0); err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_drag_failed", err, "worker_id", workerID)
		return
	}
	s.leaseUsed(r, workerID, hijackID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}
