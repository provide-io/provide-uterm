//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"cmp"
	"errors"
	"net/http"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
)

func (s *Server) handleHijackSend(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubHijack) {
		return
	}
	if !s.deps.Hub.AllowRESTSendFor(sourceIP(r)) {
		s.refuseRate(w, r, workerID, "rest_send")
		return
	}
	ctx := r.Context()
	hs, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	keys, badKeys := boundedText(body, "keys", "", 0, longestKeys)
	if body["keys"] == nil {
		badKeys = errors.New("keys must be a string")
	}
	guard, badGuard := readGuard(body)
	if !refuseField(w, cmp.Or(badKeys, badGuard)) {
		return
	}
	if keys == "" {
		bridgeError(w, http.StatusBadRequest, "keys must not be empty.")
		return
	}
	if length := utf8.RuneCountInString(keys); length > s.deps.Hub.MaxInputChars() {
		bridgeError(w, http.StatusBadRequest,
			"keys too long: "+itoa(length)+" > "+itoa(s.deps.Hub.MaxInputChars()))
		return
	}
	matched, snapshot, reason, gerr := s.deps.Hub.WaitForGuard(
		ctx, workerID, guard.promptID, guard.regex, guard.timeoutMS, guard.pollMS)
	if gerr != nil {
		matched, reason = false, gerr.Error()
	}
	if !matched {
		if reason == "" {
			reason = "prompt_guard_not_satisfied"
		}
		writeJSON(w, http.StatusConflict, map[string]any{
			"error":             reason,
			"current_prompt_id": hub.SnapshotPromptID(snapshot),
		})
		return
	}
	keys, ok = s.admittedKeys(w, r, workerID, hijackID, keys)
	if !ok {
		return
	}
	result, _ := s.deps.Hub.SendRESTOwnedInput(ctx, workerID, hijackID,
		map[string]any{"type": "input", "data": keys, "ts": s.clock.Wall()})
	if !result.Sent {
		writeOwnedInputRefusal(w, result)
		return
	}
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_send", map[string]any{
		"hijack_id":        hijackID,
		"keys":             hub.EventKeys(keys),
		"expect_prompt_id": givenString(body, "expect_prompt_id"),
		"expect_regex":     givenString(body, "expect_regex"),
	})
	freshExpires := hs.LeaseExpiresAt
	if result.LeaseExpiresAt != nil {
		freshExpires = *result.LeaseExpiresAt
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":                true,
		"worker_id":         workerID,
		"hijack_id":         hijackID,
		"sent":              keys,
		"matched_prompt_id": hub.SnapshotPromptID(snapshot),
		"lease_expires_at":  s.monoToWall(freshExpires),
	})
}

// admittedKeys returns what the input policy lets the caller of r type for keys,
// which is the whole line they complete, or writes the answer and returns
// ok=false.
func (s *Server) admittedKeys(
	w http.ResponseWriter, r *http.Request, workerID, hijackID, keys string,
) (command string, ok bool) {
	input, err := s.deps.Hub.AdmitRESTInput(
		r.Context(), workerID, hijackID, s.readerOf(r, workerID), keys)
	switch {
	case err != nil:
		s.hideError(w, bridgeError, http.StatusInternalServerError,
			inputPolicyFailed, "intercept_input_failed", err, "worker_id", workerID)
	case input.Reason == hub.RESTInputInvalidLease:
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
	case input.Reason == hub.RESTInputWaiting:
		bridgeError(w, http.StatusConflict, "Earlier input is waiting for approval.")
	case input.Reason == hub.RESTInputTooLong:
		bridgeError(w, http.StatusBadRequest, "Input too long.")
	case input.Reason == hub.RESTInputCollision:
		bridgeError(w, http.StatusConflict, approvalIDCollision)
	case input.Buffered:
		writeJSON(w, http.StatusAccepted, map[string]any{"ok": false, "status": "buffered"})
	case input.Allowed():
		return input.Command, true
	case input.Decision.Action == "hold":
		writeJSON(w, http.StatusAccepted, map[string]any{
			"ok": false, "status": "approval_required",
			"request_id": input.RequestID, "expires_at": input.ExpiresAt,
		})
	default:
		s.logger.Debug("rest_input_blocked_by_policy", "worker_id", workerID, "action", input.Decision.Action)
		bridgeError(w, http.StatusForbidden, input.Refusal())
	}
	return "", false
}

// writeOwnedInputRefusal answers a REST send/step whose owned input did not go
// out: a lease that lapsed or changed hands is 404, anything else (no worker,
// a failed delivery) is 409.
func writeOwnedInputRefusal(w http.ResponseWriter, result hub.OwnedInputResult) {
	if result.Reason == hub.OwnedInputInvalidHijack {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	bridgeError(w, http.StatusConflict, whyNotSent(result))
}

func whyNotSent(result hub.OwnedInputResult) string {
	if result.Reason == hub.TunnelNotStepped {
		return result.Reason
	}
	return "No worker connected for this session."
}

func (s *Server) handleHijackStep(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubHijack) {
		return
	}
	if !s.deps.Hub.AllowRESTSendFor(sourceIP(r)) {
		s.refuseRate(w, r, workerID, "rest_step")
		return
	}
	ctx := r.Context()
	hs, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	result, _ := s.deps.Hub.SendRESTOwnedInput(ctx, workerID, hijackID,
		controlMsg("step", hs.Owner, 0, s.clock.Wall(), ""))
	if !result.Sent {
		writeOwnedInputRefusal(w, result)
		return
	}
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_step", map[string]any{"hijack_id": hijackID})
	s.deps.Hub.Metric("hijack_steps_total", 1)
	freshExpires := hs.LeaseExpiresAt
	if result.LeaseExpiresAt != nil {
		freshExpires = *result.LeaseExpiresAt
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"lease_expires_at": s.monoToWall(freshExpires),
	})
}

func (s *Server) handleHijackRelease(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubHijack) {
		return
	}
	ctx := r.Context()
	hs, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	if !s.mayReleaseLease(r, workerID, hs) {
		bridgeError(w, http.StatusForbidden, "Not the lease owner.")
		return
	}
	released, _, releaseErr := s.deps.Hub.ReleaseRestHijackAndResume(ctx, workerID, hijackID)
	if releaseErr != nil {
		bridgeError(w, http.StatusConflict, "Unable to finalize hijack release.")
		return
	}
	if !released {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
	s.deps.Hub.Metric("hijack_releases_total", 1)
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_released",
		map[string]any{"hijack_id": hijackID, "owner": hs.Owner})
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	_ = s.deps.Hub.PruneIfIdle(ctx, workerID)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "worker_id": workerID, "hijack_id": hijackID})
}

// mayReleaseLease enforces REST lease-release ownership: the acquiring
// principal, the session owner, or a global admin. Port of _may_release_lease.
func (s *Server) mayReleaseLease(r *http.Request, workerID string, hs *hub.HijackSession) bool {
	p := principalOf(r)
	if hs.AcquiredBy == nil || *hs.AcquiredBy == identityOf(p) {
		return true
	}
	def, ok := s.deps.Registry.GetDefinition(r.Context(), workerID)
	return ok && s.deps.Authz.Belongs(p, def) && (s.deps.Authz.IsOwner(p, def) || s.deps.Authz.IsAdmin(p))
}

// registerWorkerCtlRoutes wires the worker-control REST routes. Port of
// rest_workerctl.py.
func (s *Server) registerWorkerCtlRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /worker/{worker_id}/input_mode", s.authenticated(s.handleWorkerInputMode))
	mux.HandleFunc("POST /worker/{worker_id}/disconnect_worker", s.authenticated(s.handleDisconnectWorker))
}

func (s *Server) handleWorkerInputMode(w http.ResponseWriter, r *http.Request) {
	workerID, _, ok := bridgeParams(w, r, false)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubMode) {
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	mode := stringField(body, "input_mode")
	if mode != "hijack" && mode != "open" {
		// Matches the Pydantic regex-422 for an invalid input_mode value.
		write422PathParam(w, "input_mode")
		return
	}
	okSet, errKind, err := s.deps.Hub.SetInputMode(r.Context(), workerID, mode)
	if err != nil {
		s.hideError(w, detailError, http.StatusInternalServerError, hubOperationFailed, "input_mode_set_failed", err, "worker_id", workerID)
		return
	}
	if !okSet {
		if errKind == "not_found" {
			bridgeError(w, http.StatusNotFound, "No worker registered.")
			return
		}
		bridgeError(w, http.StatusConflict, "Cannot switch to open while hijack is active.")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "input_mode": mode, "worker_id": workerID})
}

func (s *Server) handleDisconnectWorker(w http.ResponseWriter, r *http.Request) {
	workerID, _, ok := bridgeParams(w, r, false)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubAdmin) {
		return
	}
	okDisc, err := s.deps.Hub.DisconnectWorker(r.Context(), workerID)
	if err != nil {
		s.hideError(w, detailError, http.StatusInternalServerError, hubOperationFailed, "worker_disconnect_failed", err, "worker_id", workerID)
		return
	}
	if !okDisc {
		bridgeError(w, http.StatusNotFound, "No worker connected.")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "worker_id": workerID})
}
