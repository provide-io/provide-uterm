//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

// registerApprovalRoutes wires the /api/approvals list + approve/reject routes.
// Port of approvals.py. Approve/reject now resolve through hub.ResolveApproval,
// which claims the request exactly once, re-injects the held command to the
// worker (approve) or broadcasts a terminal rejection (reject), releases parked
// browsers, and broadcasts approval_resolved.
func (s *Server) registerApprovalRoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/approvals", s.authenticated(s.handleListApprovals))
	mux.HandleFunc("POST /api/approvals/{request_id}/approve", s.authenticated(s.handleApprove))
	mux.HandleFunc("POST /api/approvals/{request_id}/reject", s.authenticated(s.handleReject))
}

// handleListApprovals returns every pending approval (admin only). Port of the
// GET /api/approvals list handler.
func (s *Server) handleListApprovals(w http.ResponseWriter, r *http.Request) {
	if !s.requireApprovalAdmin(w, r) {
		return
	}
	pending := s.deps.Hub.Approvals.PendingApprovals()
	out := make([]map[string]any, 0, len(pending))
	for _, req := range pending {
		out = append(out, map[string]any{
			"id":           req.ID,
			"worker_id":    req.WorkerID,
			"submitter_id": req.SubmitterID,
			"command":      req.Command,
			"status":       string(req.Status),
			"created_at":   req.CreatedAt,
			"expires_at":   req.ExpiresAt,
		})
	}
	writeJSON(w, http.StatusOK, out)
}

// requireApprovalAdmin enforces the admin gate for approvals, returning the
// principal. It writes the (capitalized) approvals-specific 403 on failure.
func (s *Server) requireApprovalAdmin(w http.ResponseWriter, r *http.Request) bool {
	if !s.deps.Authz.IsAdmin(principalOf(r)) {
		detailError(w, http.StatusForbidden, "Admin role required")
		return false
	}
	return true
}

// decidableApproval loads the request r names for its caller to decide, or
// writes the refusal and returns ok=false. The approval gate is a two-person
// control, so nobody decides a command they submitted, either way; decision is
// "approve" or "reject".
func (s *Server) decidableApproval(w http.ResponseWriter, r *http.Request, decision string) (requestID string, ok bool) {
	if !s.requireApprovalAdmin(w, r) {
		return "", false
	}
	requestID = r.PathValue("request_id")
	req := s.deps.Hub.Approvals.Get(requestID)
	if req == nil {
		detailError(w, http.StatusNotFound, "Approval request not found")
		return "", false
	}
	if req.SubmitterID == principalOf(r).SubjectID {
		detailError(w, http.StatusForbidden, "Cannot "+decision+" your own command")
		return "", false
	}
	return requestID, true
}

func (s *Server) handleApprove(w http.ResponseWriter, r *http.Request) {
	requestID, ok := s.decidableApproval(w, r, "approve")
	if !ok {
		return
	}
	if s.fanoutDecided(w, r, requestID, true) {
		return
	}
	resolved, err := s.deps.Hub.ResolveApproval(r.Context(), requestID, true, nil, resolverPrincipal(r))
	if err != nil {
		s.logger.Debug("resolve_approval_failed", "request_id", requestID, "error", err)
		detailError(w, http.StatusConflict, "Approval input ownership is no longer valid")
		return
	}
	if !resolved {
		detailError(w, http.StatusBadRequest, "Approval request is not pending")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"status": "approved"})
}

func (s *Server) handleReject(w http.ResponseWriter, r *http.Request) {
	requestID, ok := s.decidableApproval(w, r, "reject")
	if !ok {
		return
	}
	if s.fanoutDecided(w, r, requestID, false) {
		return
	}
	var reason *string
	if v := r.URL.Query().Get("reason"); v != "" {
		reason = &v
	}
	resolved, err := s.deps.Hub.ResolveApproval(r.Context(), requestID, false, reason, resolverPrincipal(r))
	if err != nil {
		s.logger.Debug("resolve_approval_failed", "request_id", requestID, "error", err)
	}
	if !resolved {
		detailError(w, http.StatusBadRequest, "Approval request is not pending")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"status": "rejected"})
}

// fanoutDecided decides the held fan-out command requestID and answers r, or
// returns false when requestID holds no such command.
func (s *Server) fanoutDecided(w http.ResponseWriter, r *http.Request, requestID string, approve bool) bool {
	request := s.deps.Hub.Approvals.Get(requestID)
	if request == nil || !request.IsFanout {
		return false
	}
	resolution := s.fanout.Resolve(r.Context(), request, approve)
	if !resolution.Resolved {
		s.deps.Hub.Approvals.NotifyExpired()
		detailError(w, http.StatusBadRequest, "Approval request is not pending")
		return true
	}
	s.logger.Info("approval_resolved",
		"request_id", requestID, "worker_id", request.WorkerID, "approved", approve,
		"delivered", resolution.Delivered, "detail", resolution.Explained(), "resolver", principalOf(r).SubjectID)
	if !resolution.Delivered {
		detailError(w, http.StatusConflict, "Approval delivery refused: "+resolution.Explained())
		return true
	}
	answer := map[string]any{"status": "rejected"}
	if approve {
		answer["status"] = "approved"
	}
	if detail := resolution.Explained(); detail != "" {
		answer["detail"] = detail
	}
	writeJSON(w, http.StatusOK, answer)
	return true
}

// mayDecide reports whether [Server.requireApprovalAdmin] would let the principal
// of ws decide.
func (s *Server) mayDecide(ws hub.BrowserConn) bool {
	browser, ok := ws.(interface {
		serverPrincipal() *serverauth.Principal
	})
	return ok && browser.serverPrincipal() != nil && s.deps.Authz.IsAdmin(browser.serverPrincipal())
}

// resolverPrincipal adapts the request principal to a hub.Principal for the
// approval audit log (nil when unauthenticated).
func resolverPrincipal(r *http.Request) *hub.Principal {
	p := principalOf(r)
	if p == nil {
		return nil
	}
	return &hub.Principal{SubjectID: p.SubjectID}
}
