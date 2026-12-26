//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"net/http"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
)

// registerTunnelRoutes wires POST /api/connect (quick-connect) plus the full
// tunnel invite/token lifecycle. Port of tunnels.py + the /s/{id} share
// consumer from app/routes_wiring.py. The lifecycle routes are registered by
// registerTunnelLifecycleRoutes (routes_tunnels_full.go), backed by the tunnel
// package (BLAKE2b token hashing, one-time invites, share cookies).
func (s *Server) registerTunnelRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /api/connect", s.authenticated(s.handleQuickConnect))
	s.registerTunnelLifecycleRoutes(mux)
}

// reservedConnectKeys are the top-level quick-connect keys that are NOT folded
// into connector_config.
var reservedConnectKeys = map[string]struct{}{
	"connector_type": {}, "display_name": {}, "input_mode": {}, "tags": {},
	"auto_start": {}, "visibility": {}, "owner": {}, "recording_enabled": {}, "ephemeral": {},
}

func (s *Server) handleQuickConnect(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	if !s.deps.Authz.CanCreateSession(p) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	body, ok := requiredBody(w, r)
	if !ok {
		return
	}
	connectorType := strDefault(strings.TrimSpace(stringField(body, "connector_type")), "ssh")
	if !s.deps.Authz.CanUseConnector(p, connectorType) {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}
	if refusesTenant(w, body) {
		return
	}
	if !s.mayRunPrograms(w, p, connectorType) {
		return
	}
	displayName := strDefault(stringField(body, "display_name"), connectorType)
	inputMode, given := body["input_mode"] // The registry judges it as it is spelled.
	if !given {
		inputMode = "open"
	}
	connectorConfig := map[string]any{}
	for k, v := range body {
		if _, reserved := reservedConnectKeys[k]; !reserved {
			connectorConfig[k] = v
		}
	}
	payload := map[string]any{
		"session_id":       "connect-" + randHex(12),
		"display_name":     displayName,
		"connector_type":   connectorType,
		"connector_config": connectorConfig,
		"input_mode":       inputMode,
		"owner":            p.SubjectID,
		"tenant_id":        nullable(p.TenantID),
		"visibility":       "private",
		"auto_start":       true,
		"ephemeral":        true,
		"tags":             stringList(body["tags"]),
	}
	if boolField(body, "recording_enabled", false) {
		payload["recording_enabled"] = true
	}
	st, err := s.deps.Registry.CreateSession(r.Context(), payload)
	if err != nil {
		s.writeCreateError(w, err)
		return
	}
	s.audit(r, "session.create", st.SessionID, p.TenantID, map[string]any{"connector_type": connectorType, "ephemeral": true})
	writeJSON(w, http.StatusOK, s.sessionConnectResponse(st))
}
