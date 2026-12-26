//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"cmp"
	"net/http"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pynumber"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// serverFeatures is the optional behaviour a client cannot otherwise tell apart
// from an older server, listed in a ready /api/health answer (port of
// SERVER_FEATURES). "viewers.revoke.subject": the viewer-revoke route honours a
// {"subject": ...} body; a server without it ignores the body and revokes
// every share viewer of the session, so a caller must not send one blind.
var serverFeatures = []string{"viewers.revoke.subject"}

// The features listed only when configured, since a server can have either
// switched off. "sessions.capture.persist": PAM capture sessions are
// re-created under their ids after a restart
// (session_persistence.persist_capture). "sessions.previous": an ended
// capture session can be read at GET /api/previous-sessions
// (session_persistence.previous_keep_days). "sessions.previous.owner": an
// admin can set an ended capture session's owner and visibility
// (PATCH /api/previous-sessions/{id}), listed with "sessions.previous" since
// it has nothing to change without it. Port of server_features.
const (
	persistCaptureFeature   = "sessions.capture.persist"
	previousSessionsFeature = "sessions.previous"
	previousOwnerFeature    = "sessions.previous.owner"
)

// captureSocketModeFeature: the sockets this server binds for pty_capture
// sessions let the socket directory's group connect, not only this server's
// user (pam.capture_socket_mode = 0o660). Listed only then, so a capture
// producer running as another user can tell that it will be able to connect.
// Other sockets are not covered: a pty session's injected capture socket stays
// owner-only in its own private directory. Port of CAPTURE_SOCKET_MODE_FEATURE.
const captureSocketModeFeature = "capture.socket_mode"

// The features of a server that PAM gives its logins to (pam.mode = "capture").
const (
	// A capture session belongs to who logged in, or to who the operator's hook
	// says (pam.capture_owner).
	captureOwnerPamUserFeature = "sessions.capture.owner.pam_user"
	captureOwnerHookFeature    = "sessions.capture.owner.hook"
	// A producer may announce its keystroke socket (channel 0x06).
	captureInputFeature = "capture.input"
	// Logins that opened while this server was down are found at startup, so a
	// client need not create their sessions again.
	captureAdoptFeature = "sessions.capture.adopt"
)

// features is what /api/health lists, given the config.
func (s *Server) features() []string {
	out := append([]string(nil), serverFeatures...)
	if s.cfg.SessionPersistence.PersistCapture {
		out = append(out, persistCaptureFeature)
	}
	if s.cfg.SessionPersistence.PreviousKeepDays > 0 {
		out = append(out, previousSessionsFeature, previousOwnerFeature)
	}
	if s.cfg.Pam.CaptureSocketMode == serverconfig.OwnerAndGroupCaptureSocketMode {
		out = append(out, captureSocketModeFeature)
	}
	if s.cfg.Pam.Mode == "capture" {
		switch s.cfg.Pam.CaptureOwner {
		case "pam_user":
			out = append(out, captureOwnerPamUserFeature)
		case "hook":
			out = append(out, captureOwnerHookFeature)
		}
		out = append(out, captureInputFeature, captureAdoptFeature)
	}
	return out
}

// registerHealthRoutes wires the anonymous liveness/readiness/health routes and
// the authenticated security-posture route. Port of create_health_router.
func (s *Server) registerHealthRoutes(mux *routetable.Table) {
	mux.HandleFunc("GET /api/health", s.handleHealth)
	mux.HandleFunc("GET /healthz", s.handleHealthz)
	mux.HandleFunc("GET /readyz", s.handleReadyz)
	mux.HandleFunc("GET /api/security-posture", s.authenticated(s.handleSecurityPosture))
	mux.HandleFunc("GET /api/durability/capabilities", s.authenticated(s.handleDurability))
}

// handleHealth is the rich health endpoint. It is 503 until the server is ready,
// then 200 with version/uptime/session counts and the supported features.
func (s *Server) handleHealth(w http.ResponseWriter, r *http.Request) {
	if !s.isReady() {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{
			"status": "starting", "ok": false, "ready": false, "service": "uterm-server",
		})
		return
	}
	uptime := 0.0
	if s.startTime > 0 {
		uptime = pynumber.Round(s.clock.Wall()-s.startTime, 2)
	}
	active := len(s.deps.Registry.ListWithDefinitions(r.Context()))
	writeJSON(w, http.StatusOK, map[string]any{
		"status":                "ok",
		"ok":                    true,
		"ready":                 true,
		"service":               "uterm-server",
		"version":               s.deps.Version,
		"uptime_s":              uptime,
		"active_sessions":       active,
		"control_plane_backend": s.controlPlaneBackend(),
		"features":              s.features(),
	})
}

// handleHealthz is the always-200 liveness probe.
func (s *Server) handleHealthz(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, map[string]any{"status": "ok"})
}

// handleReadyz reports readiness (200) or not-ready (503).
func (s *Server) handleReadyz(w http.ResponseWriter, _ *http.Request) {
	if s.isReady() {
		writeJSON(w, http.StatusOK, map[string]any{"status": "ready"})
		return
	}
	writeJSON(w, http.StatusServiceUnavailable, map[string]any{"status": "not_ready"})
}

// handleSecurityPosture returns the full posture to admins/operators and a
// coarse view to other authenticated callers.
func (s *Server) handleSecurityPosture(w http.ResponseWriter, r *http.Request) {
	p := principalOf(r)
	secure := s.cfg.Security.Mode == "strict"
	posture := map[string]any{
		"environment": s.cfg.Environment,
		"secure":      secure,
	}
	if s.postureCallerPrivileged(p) {
		posture["mode"] = s.cfg.Security.Mode
		posture["auth_mode"] = s.cfg.Auth.Mode
		posture["block_private_connector_targets"] = s.cfg.Security.BlockPrivateConnectorTargets
	}
	writeJSON(w, http.StatusOK, posture)
}

// postureCallerPrivileged reports whether the principal is admin or operator.
func (s *Server) postureCallerPrivileged(p *serverauth.Principal) bool {
	if p == nil {
		return false
	}
	return s.deps.Authz.IsAdmin(p) || s.deps.Authz.HasRole(p, "operator")
}

func (s *Server) controlPlaneBackend() string {
	return cmp.Or(s.cfg.ControlPlane.Backend, "memory")
}

// handleDurability says what of this server's state is there after a restart. Port of
// _build_durability_capabilities.
func (s *Server) handleDurability(w http.ResponseWriter, _ *http.Request) {
	durable := []string{}
	lost := []string{
		"tunnel_tokens", "webhook_registrations", "fanout_groups", "approvals", "leases",
		"live_session_arbitration", "session_registry_runtime_state",
	}
	kept := "SQLite mode persists only the resume-token store wired into the factory."
	stored := s.controlPlaneBackend() == "sqlite"
	if stored {
		durable = append(durable, "resume_tokens")
	}
	if len(s.cfg.Auth.Gateways) > 0 { // else there are no registered SSH keys, kept or not
		kept = "SQLite mode persists only the resume-token store and the registered SSH keys."
		if stored {
			durable = append(durable, "ssh_keys")
		} else {
			lost = append(lost, "ssh_keys")
		}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"control_plane_backend": s.controlPlaneBackend(),
		"durable_state":         durable,
		"process_local_state":   lost,
		"ha_safe":               false,
		"notes": []string{
			kept,
			"Session records, approvals, and hijack leases are in-memory and are lost on restart.",
			"Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
			"Run one active FastAPI control-plane instance, or use the durable backend for HA deployments.",
		},
	})
}
