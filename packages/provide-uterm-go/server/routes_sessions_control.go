//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"errors"
	"maps"
	"net/http"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// registerSessionControlRoutes wires the per-session control + read routes.
func (s *Server) registerSessionControlRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /api/sessions/{session_id}/connect", s.authenticated(s.handleConnectSession))
	mux.HandleFunc("POST /api/sessions/{session_id}/disconnect", s.authenticated(s.handleDisconnectSession))
	mux.HandleFunc("POST /api/sessions/{session_id}/restart", s.authenticated(s.handleRestartSession))
	mux.HandleFunc("POST /api/sessions/{session_id}/mode", s.authenticated(s.handleSessionMode))
	mux.HandleFunc("POST /api/sessions/{session_id}/clear", s.authenticated(s.handleClearSession))
	mux.HandleFunc("POST /api/sessions/{session_id}/annotate", s.authenticated(s.handleAnnotateSession))
	mux.HandleFunc("POST /api/sessions/{session_id}/analyze", s.authenticated(s.handleAnalyzeSession))
	mux.HandleFunc("GET /api/sessions/{session_id}/snapshot", s.authenticated(s.handleSessionSnapshot))
	mux.HandleFunc("GET /api/sessions/{session_id}/events", s.authenticated(s.handleSessionEvents))
	mux.HandleFunc("GET /api/sessions/{session_id}/events/watch", s.authenticated(s.handleWatchSessionEvents))
}

// sessionFor validates the id, loads the definition (404), and asks whether the
// caller may (403). It returns the id + definition on success.
func (s *Server) sessionFor(
	w http.ResponseWriter, r *http.Request, may func(*serverauth.Principal, *serverconfig.SessionDefinition) bool,
) (string, *serverconfig.SessionDefinition, bool) {
	id := r.PathValue("session_id")
	if !requireID(w, "session_id", id) {
		return "", nil, false
	}
	def, ok := s.definitionOr404(w, r, id)
	if !ok {
		return "", nil, false
	}
	if !may(principalOf(r), def) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return "", nil, false
	}
	return id, def, true
}

// gatedSession is the session of a request that manages it, for a caller who has
// the capability by who they are.
func (s *Server) gatedSession(w http.ResponseWriter, r *http.Request, cap string) (string, *serverconfig.SessionDefinition, bool) {
	return s.sessionFor(w, r, func(p *serverauth.Principal, def *serverconfig.SessionDefinition) bool {
		return s.deps.Authz.CanMutateSession(p, def, cap)
	})
}

// readableSession is the session of a request that reads its terminal.
func (s *Server) readableSession(w http.ResponseWriter, r *http.Request) (string, bool) {
	id, _, ok := s.sessionFor(w, r, s.deps.Authz.CanReadSession)
	return id, ok
}

// statusOrNotFound writes st or a 404 unknown-session for a lifecycle op.
func (s *Server) statusOrNotFound(w http.ResponseWriter, id string, st *SessionStatus, err error) {
	if err != nil {
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return
	}
	writeJSON(w, http.StatusOK, st)
}

func (s *Server) handleConnectSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.gatedSession(w, r, "session.control.connect")
	if !ok {
		return
	}
	st, err := s.deps.Registry.StartSession(r.Context(), id)
	s.statusOrNotFound(w, id, st, err)
}

func (s *Server) handleDisconnectSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.gatedSession(w, r, "session.control.connect")
	if !ok {
		return
	}
	st, err := s.deps.Registry.StopSession(r.Context(), id)
	s.statusOrNotFound(w, id, st, err)
}

func (s *Server) handleRestartSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.gatedSession(w, r, "session.control.connect")
	if !ok {
		return
	}
	st, err := s.deps.Registry.RestartSession(r.Context(), id)
	s.statusOrNotFound(w, id, st, err)
}

func (s *Server) handleClearSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.gatedSession(w, r, "session.control.clear")
	if !ok {
		return
	}
	st, err := s.deps.Registry.ClearSession(r.Context(), id)
	s.statusOrNotFound(w, id, st, err)
}

func (s *Server) handleSessionMode(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.sessionFor(w, r, func(p *serverauth.Principal, def *serverconfig.SessionDefinition) bool {
		return s.deps.Authz.CanDriveSession(p, def, "session.control.mode")
	})
	if !ok {
		return
	}
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
		return
	}
	mode := strings.TrimSpace(stringField(body, "input_mode"))
	if mode != "open" && mode != "hijack" {
		detailError(w, http.StatusUnprocessableEntity, "input_mode must be 'open' or 'hijack'")
		return
	}
	st, err := s.deps.Registry.SetMode(r.Context(), id, mode)
	s.statusOrNotFound(w, id, st, err)
}

func (s *Server) handleAnalyzeSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.sessionFor(w, r, s.deps.Authz.CanReadSessionWithoutLink)
	if !ok {
		return
	}
	analysis, err := s.deps.Registry.AnalyzeSession(r.Context(), id)
	if err != nil {
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"session_id": id, "analysis": analysis})
}

// maxSnapshotWaitMS is how long a reader may wait for a new screen.
const maxSnapshotWaitMS = 10_000

// handleSessionSnapshot answers with the last screen that the hub was sent. With
// wait_ms the worker is asked for a new one first; one that does not come in
// time leaves the reader with the last. Port of registry.last_snapshot.
func (s *Server) handleSessionSnapshot(w http.ResponseWriter, r *http.Request) {
	waitMS, ok := boundedQueryInt(w, r, "wait_ms", 0, 0, maxSnapshotWaitMS)
	if !ok {
		return
	}
	id, ok := s.readableSession(w, r)
	if !ok {
		return
	}
	var fresh map[string]any
	if waitMS > 0 {
		fresh, _ = s.deps.Hub.WaitForSnapshot(r.Context(), id, nil, waitMS)
	}
	last, _ := s.deps.Hub.GetLastSnapshot(r.Context(), id, nil) // fails for a recipient only
	snapshot, ok := s.redactedSnapshot(w, r, id, last)
	if !ok {
		return
	}
	// Without a screen it is null, as the reference's None.
	writeJSON(w, http.StatusOK, s.withFreshness(snapshot, waitMS > 0, fresh != nil))
}

// withFreshness is snapshot with how old it is and where it came from: a screen
// that does not change may be an idle terminal's, or that of a worker that is
// long gone. Its age is null without a usable time. Port of
// _stamp_snapshot_freshness.
func (s *Server) withFreshness(snapshot map[string]any, requested, fresh bool) map[string]any {
	if snapshot == nil {
		return nil
	}
	out := maps.Clone(snapshot)
	out["snapshot_age_ms"] = nil
	if ts, _ := snapshot["ts"].(float64); ts > 0 {
		out["snapshot_age_ms"] = max(0, int((s.clock.Wall()-ts)*1000)) // clocks may differ
	}
	out["snapshot_source"] = "cache"
	if fresh {
		out["snapshot_source"] = "fresh"
	}
	out["snapshot_requested"] = requested
	return out
}

func (s *Server) handleAnnotateSession(w http.ResponseWriter, r *http.Request) {
	id, _, ok := s.gatedSession(w, r, "session.control.update")
	if !ok {
		return
	}
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
		return
	}
	label := strings.TrimSpace(stringField(body, "label"))
	if label == "" {
		detailError(w, http.StatusBadRequest, "label is required")
		return
	}
	severity := stringField(body, "severity")
	if severity == "" {
		severity = "info"
	}
	switch severity {
	case "info", "warning", "high", "critical":
	default:
		detailError(w, http.StatusBadRequest, "invalid severity: "+severity)
		return
	}
	ann := Annotation{
		Label:       label,
		Description: stringField(body, "description"),
		Severity:    severity,
		Principal:   principalOf(r).SubjectID,
	}
	// Recorded first — the registry writes it into the session's recording
	// while one is open — then published on the hub's event ring for live
	// observers, as the reference's annotate_session does, which answers with
	// that event's seq.
	ts, _, err := s.deps.Registry.AnnotateSession(r.Context(), id, ann)
	if errors.Is(err, ErrNoRuntime) {
		detailError(w, http.StatusNotFound, "no active runtime for session: "+id)
		return
	}
	if err != nil {
		s.hideError(w, detailError, http.StatusInternalServerError, annotationFailed,
			"session_annotate_failed", err, "session_id", id)
		return
	}
	// The hub redacts what enters its ring; the audit log gets that copy too.
	evt, _ := s.deps.Hub.AppendEventData(r.Context(), id, "annotation", ann.Data()) // never fails
	annotated, _ := evt["data"].(map[string]any)
	s.audit(r, "session.annotate", id, annotated)
	writeJSON(w, http.StatusOK, map[string]any{"ts": ts, "seq": evt["seq"]})
}

// givenString is a string field, nil when it was not given.
func givenString(m map[string]any, k string) any {
	if v, ok := m[k].(string); ok {
		return v
	}
	return nil
}

// stringField reads a string field, tolerating a missing/non-string value.
func stringField(m map[string]any, k string) string {
	if v, ok := m[k].(string); ok {
		return v
	}
	return ""
}

// splitCSV splits a comma list, trimming and dropping empties.
func splitCSV(v string) []string {
	parts := strings.Split(v, ",")
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		if t := strings.TrimSpace(p); t != "" {
			out = append(out, t)
		}
	}
	return out
}
