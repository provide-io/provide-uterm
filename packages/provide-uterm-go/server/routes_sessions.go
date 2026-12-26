//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"maps"
	"net/http"
	"slices"
	"sort"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// registerSessionRoutes wires the /api/sessions routes. Port of sessions.py.
func (s *Server) registerSessionRoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/sessions", s.authenticated(s.handleListSessions))
	mux.HandleFunc("DELETE /api/sessions", s.authenticated(s.handleBulkDeleteSessions))
	mux.HandleFunc("POST /api/sessions", s.authenticated(s.handleCreateSession))
	mux.HandleFunc("GET /api/sessions/{session_id}", s.shared(s.handleGetSession))
	mux.HandleFunc("PATCH /api/sessions/{session_id}", s.shared(s.handlePatchSession))
	mux.HandleFunc("DELETE /api/sessions/{session_id}", s.shared(s.handleDeleteSession))
	s.registerSessionControlRoutes(mux)
	s.registerViewerRoutes(mux)
	s.registerPreviousSessionRoutes(mux)
}

// definitionOr404 loads a session definition, writing 404 when unknown. One that the
// caller may not know of is answered as one that is not there.
func (s *Server) definitionOr404(w http.ResponseWriter, r *http.Request, id string) (*serverconfig.SessionDefinition, bool) {
	def, ok := s.deps.Registry.GetDefinition(r.Context(), id)
	if !ok || !s.deps.Authz.CanKnowOf(principalOf(r), def) {
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return nil, false
	}
	return def, true
}

// sessionTenant is the tenant that the session of that id is of, and nil when it has
// none or is not there.
func (s *Server) sessionTenant(id string) *string {
	def, ok := s.deps.Registry.GetDefinition(context.Background(), id)
	if !ok {
		return nil
	}
	return def.TenantID
}

// readerOf is the caller of r as a reader of what the session of that id says.
func (s *Server) readerOf(r *http.Request, id string) *browserConn {
	p := principalOf(r)
	def, ok := s.deps.Registry.GetDefinition(r.Context(), id)
	return &browserConn{principal: p, onlyWatches: ok && !s.deps.Authz.Reaches(p, def)}
}

// shownTo is st as an answer to p shows it. Whose the session is, is for those of its
// tenant.
func (s *Server) shownTo(p *serverauth.Principal, def *serverconfig.SessionDefinition, st *SessionStatus) *SessionStatus {
	if s.deps.Authz.Reaches(p, def) {
		return st
	}
	shown := *st
	shown.Owner, shown.TenantID = nil, nil
	return &shown
}

// refusesTenant answers a request that says whose something is, which the server says
// by who makes it, and reports whether it did.
func refusesTenant(w http.ResponseWriter, body map[string]any) bool {
	_, given := body["tenant_id"]
	if given {
		detailError(w, http.StatusUnprocessableEntity, "tenant_id is server-assigned and cannot be supplied")
	}
	return given
}

// handleListSessions lists readable sessions with query filtering + paging.
func (s *Server) handleListSessions(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	q := r.URL.Query()
	items := s.deps.Registry.ListWithDefinitions(r.Context())
	out := make([]*SessionStatus, 0, len(items))
	for _, it := range items {
		if it.Status == nil || it.Definition == nil {
			continue
		}
		if !s.deps.Authz.CanReadSession(p, it.Definition) {
			continue
		}
		out = append(out, s.shownTo(p, it.Definition, it.Status))
	}
	out = filterSessions(out, q)
	sortSessions(out, q.Get("sort"), q.Get("order"))
	limit := queryInt(r, "limit", 50, 1, 200)
	offset := queryInt(r, "offset", 0, 0, 1<<30)
	out = pageSessions(out, offset, limit)
	writeJSON(w, http.StatusOK, out)
}

// filterSessions applies the tag/connector_type/visibility/state/q filters.
func filterSessions(in []*SessionStatus, q map[string][]string) []*SessionStatus {
	tags := q["tag"]
	connector := first(q, "connector_type")
	visibility := first(q, "visibility")
	// A caller-supplied ?state= is compared as the wire string; an unknown name
	// simply matches nothing.
	state := SessionLifecycleState(first(q, "state"))
	search := strings.ToLower(first(q, "q"))
	out := in[:0:0]
	for _, st := range in {
		if len(tags) > 0 && !hasAllTags(st.Tags, tags) {
			continue
		}
		if connector != "" && st.ConnectorType != connector {
			continue
		}
		if visibility != "" && st.Visibility != visibility {
			continue
		}
		if state != "" && st.LifecycleState != state {
			continue
		}
		if search != "" && !sessionMatchesSearch(st, search) {
			continue
		}
		out = append(out, st)
	}
	return out
}

func first(q map[string][]string, k string) string {
	if v := q[k]; len(v) > 0 {
		return v[0]
	}
	return ""
}

func hasAllTags(have []string, want []string) bool {
	set := make(map[string]struct{}, len(have))
	for _, t := range have {
		set[t] = struct{}{}
	}
	for _, t := range want {
		if _, ok := set[t]; !ok {
			return false
		}
	}
	return true
}

func sessionMatchesSearch(st *SessionStatus, needle string) bool {
	if strings.Contains(strings.ToLower(st.SessionID), needle) ||
		strings.Contains(strings.ToLower(st.DisplayName), needle) {
		return true
	}
	for _, t := range st.Tags {
		if strings.Contains(strings.ToLower(t), needle) {
			return true
		}
	}
	return false
}

// sortSessions sorts by an allow-listed key (default created_at), descending
// unless order=="asc".
func sortSessions(in []*SessionStatus, key, order string) {
	switch key {
	case "created_at", "display_name", "session_id":
	default:
		key = "created_at"
	}
	asc := order == "asc"
	sort.SliceStable(in, func(i, j int) bool {
		var a, b string
		switch key {
		case "display_name":
			a, b = in[i].DisplayName, in[j].DisplayName
		case "session_id":
			a, b = in[i].SessionID, in[j].SessionID
		default:
			a, b = in[i].CreatedAt, in[j].CreatedAt
		}
		if asc {
			return a < b
		}
		return a > b
	})
}

func pageSessions(in []*SessionStatus, offset, limit int) []*SessionStatus {
	if offset >= len(in) {
		return []*SessionStatus{}
	}
	end := offset + limit
	if end > len(in) {
		end = len(in)
	}
	return in[offset:end]
}

// handleGetSession returns one session's status.
func (s *Server) handleGetSession(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("session_id")
	def, ok := s.definitionOr404(w, r, id)
	if !ok {
		return
	}
	if !s.deps.Authz.CanReadSession(principalOf(r), def) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	st, err := s.deps.Registry.GetSession(r.Context(), id)
	if err != nil {
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return
	}
	writeJSON(w, http.StatusOK, s.shownTo(principalOf(r), def, st))
}

// handleCreateSession creates a session, enforcing owner scoping for non-admins.
func (s *Server) handleCreateSession(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	if !s.deps.Authz.CanCreateSession(p) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
		return
	}
	if !s.deps.Authz.CanUseConnector(p, stringField(body, "connector_type")) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	if !s.mayRunPrograms(w, p, stringField(body, "connector_type")) {
		return
	}
	if refusesTenant(w, body) {
		return
	}
	body["tenant_id"] = nullable(p.TenantID)
	if !s.deps.Authz.IsAdmin(p) {
		owner, hasOwner := body["owner"]
		if hasOwner && owner != nil && owner != p.SubjectID {
			detailError(w, http.StatusForbidden, "owner must match authenticated subject")
			return
		}
		body["owner"] = p.SubjectID
	}
	st, err := s.deps.Registry.CreateSession(r.Context(), body)
	if err != nil {
		s.writeCreateError(w, err)
		return
	}
	s.audit(r, "session.create", st.SessionID, p.TenantID, nil)
	writeJSON(w, http.StatusOK, st)
}

// mayRunPrograms reports whether p may set up a session of this kind, and answers the
// request when not. It is asked before anybody looks at what the session is to run.
func (s *Server) mayRunPrograms(w http.ResponseWriter, p *serverauth.Principal, connectorType string) bool {
	may := s.deps.Authz.CanSetUpConnector(p, connectorType)
	if !may {
		detailError(w, http.StatusForbidden, "only an admin of the server may run programs on it")
	}
	return may
}

// writeCreateError maps a create/connect registry error to its status code.
func (s *Server) writeCreateError(w http.ResponseWriter, err error) {
	var ve *SessionValidationError
	var ce *SessionConflictError
	var ee *EgressBlockedError
	switch {
	case errors.As(err, &ve):
		detailError(w, http.StatusUnprocessableEntity, ve.Msg)
	case errors.As(err, &ee):
		detailError(w, http.StatusUnprocessableEntity, ee.Msg)
	case errors.As(err, &ce):
		detailError(w, http.StatusConflict, ce.Msg)
	default:
		s.hideError(w, detailError, http.StatusInternalServerError, sessionCreateFailed, "session_create_failed", err)
	}
}

// handlePatchSession applies a partial update.
func (s *Server) handlePatchSession(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("session_id")
	def, ok := s.definitionOr404(w, r, id)
	if !ok {
		return
	}
	if !s.deps.Authz.CanMutateSession(principalOf(r), def, "session.control.update") {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
		return
	}
	if _, given := body["connector_config"]; given && !s.mayRunPrograms(w, principalOf(r), def.ConnectorType) {
		return
	}
	if refusesTenant(w, body) {
		return
	}
	if _, given := body["owner"]; given && !s.deps.Authz.IsAdmin(principalOf(r)) {
		detailError(w, http.StatusForbidden, "admin privileges required to reassign owner")
		return
	}
	before := nullable(def.Owner)
	st, err := s.deps.Registry.UpdateSession(r.Context(), id, body)
	if err != nil {
		var ve *SessionValidationError
		if errors.As(err, &ve) {
			detailError(w, http.StatusUnprocessableEntity, ve.Msg)
			return
		}
		detailError(w, http.StatusNotFound, "unknown session: "+id)
		return
	}
	if _, given := body["owner"]; given {
		if owner := nullable(st.Owner); owner != before {
			s.audit(r, "session.owner_change", id, def.TenantID, map[string]any{"from": before, "to": owner})
		}
	}
	writeJSON(w, http.StatusOK, st)
}

// nullable is a text that may be missing, as JSON has it.
func nullable(text *string) any {
	if text == nil {
		return nil
	}
	return *text
}

// handleDeleteSession deletes a session (idempotent) and returns {"ok":true}.
func (s *Server) handleDeleteSession(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("session_id")
	def, ok := s.definitionOr404(w, r, id)
	if !ok {
		return
	}
	if !s.deps.Authz.CanMutateSession(principalOf(r), def, "session.control.delete") {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	_ = s.deps.Registry.DeleteSession(r.Context(), id)
	s.audit(r, "session.delete", id, def.TenantID, nil)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

// handleBulkDeleteSessions deletes sessions matching a state/age filter (admin).
func (s *Server) handleBulkDeleteSessions(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	if !s.deps.Authz.IsAdmin(p) {
		detailError(w, http.StatusForbidden, "admin privileges required for bulk delete")
		return
	}
	body, ok := decodeJSONBody(r)
	if !ok {
		detailError(w, http.StatusUnprocessableEntity, "invalid request body")
		return
	}
	filter, stateFilter, olderThan, err := bulkDeleteFilter(body)
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	now := s.clock.Wall()
	deleted := 0
	ofTenant := map[string][]string{} // by tenant, "" for none
	for _, it := range s.deps.Registry.ListWithDefinitions(r.Context()) {
		if it.Status == nil || it.Definition == nil {
			continue
		}
		if !s.deps.Authz.CanMutateSession(p, it.Definition, "session.control.delete") {
			continue
		}
		if stateFilter != "" && it.Status.LifecycleState != stateFilter {
			continue
		}
		if olderThan != nil {
			if it.Status.StoppedAt == nil || now-*it.Status.StoppedAt < *olderThan {
				continue
			}
		}
		_ = s.deps.Registry.DeleteSession(r.Context(), it.Status.SessionID)
		deleted++
		tenant := identity.Text(it.Definition.TenantID)
		ofTenant[tenant] = append(ofTenant[tenant], it.Status.SessionID)
	}
	for _, tenant := range slices.Sorted(maps.Keys(ofTenant)) {
		ids := ofTenant[tenant]
		s.audit(r, "session.bulk_delete", strings.Join(ids, ","), optString(tenant), map[string]any{"count": len(ids), "filter": filter})
	}
	writeJSON(w, http.StatusOK, map[string]any{"deleted": deleted})
}

// bulkDeleteFilter reads which sessions a bulk delete is for: those in state, if that
// is not "", which stopped longer ago than olderThan, if that is given. What it cannot
// read must not widen the delete, so only a filter that is there and empty means all.
func bulkDeleteFilter(body map[string]any) (filter map[string]any, state SessionLifecycleState, olderThan *float64, err error) {
	filter, isObject := body["filter"].(map[string]any)
	if !isObject {
		return nil, "", nil, errors.New("filter must be an object")
	}
	if len(body) > 1 {
		return nil, "", nil, errors.New("nothing but filter may be given")
	}
	for name, value := range filter {
		switch name {
		case "state":
			text, _ := value.(string)
			if state = SessionLifecycleState(text); !state.Valid() {
				return nil, "", nil, errors.New("state must be one of error, running, starting, stopped")
			}
		case "older_than_s":
			if olderThan, err = finiteNumber(filter, name); err != nil {
				return nil, "", nil, err
			}
			if olderThan == nil {
				return nil, "", nil, errors.New("older_than_s must be a finite number")
			}
		default:
			return nil, "", nil, errors.New("sessions can only be filtered by state and older_than_s")
		}
	}
	return filter, state, olderThan, nil
}

// audit records what the caller of r did, to sessionID of sessionTenant if it was to a
// session.
func (s *Server) audit(r *http.Request, action, sessionID string, sessionTenant *string, detail map[string]any) {
	p := principalOf(r)
	s.deps.Audit.Record(audit.Event{
		Action: action, Principal: p.SubjectID, TenantID: p.TenantID,
		SessionID: sessionID, SessionTenantID: sessionTenant, SourceIP: sourceIP(r), Detail: detail,
	})
}
