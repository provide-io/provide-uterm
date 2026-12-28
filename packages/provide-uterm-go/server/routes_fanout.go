//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"cmp"
	"errors"
	"fmt"
	"math"
	"net/http"
	"slices"
	"unicode/utf8"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/audit"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/fanout"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/identity"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/sessionid"
)

const (
	// unavailableFanoutAuthorization matches the Python create_group wiring
	// gate's body so the cross-language contract canonicalizes it identically.
	unavailableFanoutAuthorization = "fan-out authorization is unavailable"
)

// registerFanoutRoutes wires the fan-out group CRUD + send + grant routes. Port
// of fanout/_routes.register_fanout_routes. Every route requires a
// global administrator. What a group or a send comes to is told in the {"error": ...}
// envelope of the Python JSONResponse handlers (bridgeError); who may ask, and what
// for, in the {"detail": ...} /api shape.
func (s *Server) registerFanoutRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /api/fanout/groups", s.authenticated(s.fanoutAdmin(s.handleFanoutCreate)))
	mux.HandleFunc("GET /api/fanout/groups", s.authenticated(s.fanoutAdmin(s.handleFanoutList)))
	mux.HandleFunc("DELETE /api/fanout/groups/{group_id}", s.authenticated(s.fanoutAdmin(s.handleFanoutDelete)))
	mux.HandleFunc("POST /api/fanout/groups/{group_id}/send", s.authenticated(s.fanoutAdmin(timedOperation("fanout.send", s.handleFanoutSend))))
	mux.HandleFunc("POST /api/fanout/groups/{group_id}/grants", s.authenticated(s.fanoutAdmin(s.handleFanoutGrant)))
}

// fanoutAdmin enforces the global-admin boundary before a fan-out handler can
// parse a body or resolve a group. Session-scoped admin grants are deliberately
// insufficient for a multi-session operation.
func (s *Server) fanoutAdmin(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !s.deps.Authz.IsAdmin(principalOf(r)) {
			detailError(w, http.StatusForbidden, "global admin role required")
			return
		}
		next(w, r)
	}
}

// What a group and a send may ask for. Port of the limits in fanout/_routes.
const (
	// longestWaitMS is the longest a send may wait for a member.
	longestWaitMS = 600_000
	// longestGroupName and longestGrantee are in characters.
	longestGroupName = 200
	longestGrantee   = 1024
)

// millisecondsField reads an optional duration body field as wholeNumber does,
// and refuses one that is longer than a send may wait. Port of
// fanout/_routes._milliseconds.
func millisecondsField(body map[string]any, key string) (*int, error) {
	const past64Bits = 1 << 63
	if number, err := anyWholeNumber(body, key); err == nil && number != nil && math.Abs(*number) >= past64Bits {
		return nil, errors.New(key + " must be a whole number")
	}
	value, err := wholeNumber(body, key)
	if value != nil && (*value < 0 || *value > longestWaitMS) {
		return nil, fmt.Errorf("%s must be a whole number from 0 to %d", key, longestWaitMS)
	}
	return value, err
}

// textField reads a text body field; the error is the 422 detail without one, or for
// anything else in it, null included. Port of fanout/_routes._text.
func textField(body map[string]any, key string) (string, error) {
	given, there := body[key]
	if !there {
		return "", missingField(key)
	}
	text, isText := given.(string)
	if !isText {
		return "", errors.New(key + " must be a string")
	}
	return text, nil
}

func missingField(key string) error { return errors.New(key + " is required") }

// nameField is textField for what names somebody or something: neither empty nor of
// more than longest characters. Port of fanout/_routes._name.
func nameField(body map[string]any, key string, longest int) (string, error) {
	text, err := textField(body, key)
	switch {
	case err != nil:
		return "", err
	case text == "":
		return "", missingField(key)
	case utf8.RuneCountInString(text) > longest:
		return "", fmt.Errorf("%s must be a string of at most %d characters", key, longest)
	}
	return text, nil
}

// groupFromBody is the group that body asks for, or which of its fields is of the
// wrong type or out of range. null stands for the default of a number and of the error pattern.
func groupFromBody(body map[string]any) (*fanout.Group, error) {
	members, given := body["worker_ids"]
	workerIDs, isList := StringList(members)
	if given && !isList {
		return nil, errors.New("worker_ids must be a list of strings")
	}
	if slices.ContainsFunc(workerIDs, func(id string) bool {
		return !sessionid.IsValid(id)
	}) {
		return nil, errors.New("worker_ids must be a list of session ids")
	}
	if len(workerIDs) == 0 {
		return nil, missingField("worker_ids") // No route adds one later.
	}
	name, err := nameField(body, "name", longestGroupName)
	if err != nil {
		return nil, err
	}
	mode, given := body["mode"]
	if given && mode != "parallel" && mode != "sequential" {
		return nil, errors.New("mode must be parallel or sequential")
	}
	stop, isBool := body["stop_on_first_error"].(bool)
	if _, given := body["stop_on_first_error"]; given && !isBool {
		return nil, errors.New("stop_on_first_error must be true or false")
	}
	pattern, isText := body["error_pattern"].(string)
	if body["error_pattern"] != nil && !isText {
		return nil, errors.New("error_pattern must be a string")
	}
	quiesceMS, badQuiesce := millisecondsField(body, "quiesce_ms")
	maxResponseMS, badMax := millisecondsField(body, "max_response_ms")
	threshold, badThreshold := finiteNumber(body, "divergence_threshold")
	if err := cmp.Or(badQuiesce, badMax, badThreshold); err != nil {
		return nil, err
	}
	if threshold != nil && (*threshold < 0 || *threshold > 1) {
		return nil, errors.New("divergence_threshold must be a number from 0 to 1")
	}
	group := &fanout.Group{
		Name: name, WorkerIDs: append([]string{}, workerIDs...), Mode: "parallel", StopOnFirstError: stop,
		ErrorPattern: pattern, QuiesceMS: 500, MaxResponseMS: 10_000, DivergenceThreshold: 0.8,
	}
	if given {
		group.Mode = mode.(string)
	}
	if quiesceMS != nil {
		group.QuiesceMS = *quiesceMS
	}
	if maxResponseMS != nil {
		group.MaxResponseMS = *maxResponseMS
	}
	if threshold != nil {
		group.DivergenceThreshold = *threshold
	}
	return group, nil
}

// handleFanoutCreate creates a fan-out group. Port of the POST /groups handler:
// it rejects (403) any known session the principal cannot read, then persists
// the group (400 on size/pattern validation failure).
func (s *Server) handleFanoutCreate(w http.ResponseWriter, r *http.Request) {
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	group, err := groupFromBody(body)
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	// Fail closed before any member work: a controller whose authorization
	// dependency is unwired cannot judge access at all, so admitting on the
	// checks that happen to remain wired would be a silent downgrade.
	if !s.fanout.AuthorizationReady() {
		bridgeError(w, http.StatusForbidden, unavailableFanoutAuthorization)
		return
	}
	p := principalOf(r)

	// Strict by default: unknown members require an explicit dormant-member
	// opt-in, while known members always require current session access.
	for _, wid := range group.WorkerIDs {
		def, ok := s.deps.Registry.GetDefinition(r.Context(), wid)
		// One that the caller may not know of is not there, and a send refuses it.
		if !ok || !s.deps.Authz.CanKnowOf(p, def) {
			if !s.cfg.FanoutAllowUnknownMembers {
				bridgeError(w, http.StatusBadRequest, "unknown fan-out session: "+wid)
				return
			}
			continue
		}
		if !s.deps.Authz.Belongs(p, def) || !s.deps.Authz.CanReadSession(p, def) {
			bridgeError(w, http.StatusForbidden, "forbidden: no read access to session "+wid)
			return
		}
	}

	group.GroupID, group.CreatedBy, group.CreatedAt = randHex(32), identityOf(p), s.clock.Wall()
	groupID, err := s.fanout.CreateGroup(group, identityOf(p))
	if err != nil {
		s.writeCreateGroupError(w, err)
		return
	}
	s.audit(r, "fanout.create_group", "", nil, map[string]any{"group_id": groupID, "name": group.Name})
	writeJSON(w, http.StatusOK, map[string]any{
		"group_id":      groupID,
		"name":          group.Name,
		"session_count": len(group.WorkerIDs),
	})
}

// writeCreateGroupError answers a failed CreateGroup. Only a refusal written for
// the caller (fanout.GroupRejectedError) is a 400 carrying its message, as in
// the reference. Anything else is a server fault: it is logged and answered
// with the framework-style generic 500, never echoed, because its text
// describes the server (a store's DSN, a path), not the request.
func (s *Server) writeCreateGroupError(w http.ResponseWriter, err error) {
	var rejected *fanout.GroupRejectedError
	if errors.As(err, &rejected) {
		bridgeError(w, http.StatusBadRequest, rejected.Error())
		return
	}
	s.logger.Error("fanout_create_group_failed", "error", err.Error())
	http.Error(w, http.StatusText(http.StatusInternalServerError), http.StatusInternalServerError)
}

// handleFanoutList lists the groups visible to the caller. Port of GET /groups.
func (s *Server) handleFanoutList(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	groups := s.fanout.ListGroups(identityOf(p))
	out := make([]map[string]any, 0, len(groups))
	for _, g := range groups {
		out = append(out, map[string]any{
			"group_id":      g.GroupID,
			"name":          g.Name,
			"session_count": len(g.WorkerIDs),
			"mode":          g.Mode,
		})
	}
	writeJSON(w, http.StatusOK, out)
}

// handleFanoutDelete deletes a group (creator only). Port of DELETE /groups/{id}.
func (s *Server) handleFanoutDelete(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	groupID := r.PathValue("group_id")
	existing := s.fanout.GetGroup(groupID, identityOf(p))
	if existing == nil {
		bridgeError(w, http.StatusNotFound, "group not found")
		return
	}
	if existing.CreatedBy != identityOf(p) {
		bridgeError(w, http.StatusForbidden, "only the group creator can delete it")
		return
	}
	s.fanout.DeleteGroup(groupID, identityOf(p))
	s.audit(r, "fanout.delete_group", "", nil, map[string]any{"group_id": groupID})
	w.WriteHeader(http.StatusNoContent)
}

// auditedCommandMax is how much of a command the audit log quotes.
const auditedCommandMax = 120

// handleFanoutSend broadcasts input to a group and returns per-session results.
// Port of POST /groups/{id}/send.
func (s *Server) handleFanoutSend(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	groupID := r.PathValue("group_id")
	group := s.fanout.GetGroup(groupID, identityOf(p))
	if group == nil {
		bridgeError(w, http.StatusNotFound, "group not found")
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	data, badData := textField(body, "data")
	quiesceMS, badQuiesce := millisecondsField(body, "quiesce_ms")
	maxResponseMS, badMax := millisecondsField(body, "max_response_ms")
	if err := cmp.Or(badData, badQuiesce, badMax); err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	// The controller resolves and authorizes the stored membership itself.
	result, err := s.fanout.Send(r.Context(), groupID, data, p, quiesceMS, maxResponseMS)
	if err != nil {
		if errors.Is(err, fanout.ErrAdminRequired) || errors.Is(err, fanout.ErrPrincipalRequired) {
			bridgeError(w, http.StatusForbidden, "global admin role required")
		} else {
			bridgeError(w, http.StatusServiceUnavailable, err.Error())
		}
		return
	}
	s.recordFanoutSend(p, sourceIP(r), data, result)
	writeJSON(w, http.StatusOK, result.Map())
}

// recordFanoutSend puts into the audit log what p sent to a group, over
// whichever way it came. Port of record_send.
func (s *Server) recordFanoutSend(p *serverauth.Principal, sourceIP, data string, result fanout.Result) {
	// Redacted whole: a cut could leave part of a secret that no rule knows.
	command := screen.FirstChars(hub.WithoutSecrets(data), auditedCommandMax)
	s.deps.Audit.Record(audit.Event{
		Action: "fanout.send", Principal: p.SubjectID, TenantID: p.TenantID, SourceIP: sourceIP,
		Detail: map[string]any{"group_id": result.GroupID, "send_id": result.SendID, "command": command},
	})
}

// handleFanoutGrant grants another principal access to a group (creator only).
// Port of POST /groups/{id}/grants.
func (s *Server) handleFanoutGrant(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	groupID := r.PathValue("group_id")
	existing := s.fanout.GetGroup(groupID, identityOf(p))
	if existing == nil {
		bridgeError(w, http.StatusNotFound, "group not found")
		return
	}
	if existing.CreatedBy != identityOf(p) {
		bridgeError(w, http.StatusForbidden, "only the group creator can grant access")
		return
	}
	body, ok := jsonObjectBody(w, r)
	if !ok {
		return
	}
	grantee, err := nameField(body, "grantee", longestGrantee)
	if err != nil {
		detailError(w, http.StatusUnprocessableEntity, err.Error())
		return
	}
	// Somebody of the creator's own tenant: a name says nothing about another's.
	s.fanout.GrantAccess(groupID, identity.In(p.TenantID, grantee), identityOf(p))
	s.audit(r, "fanout.grant_access", "", nil, map[string]any{"group_id": groupID, "grantee": grantee})
	w.WriteHeader(http.StatusNoContent)
}
