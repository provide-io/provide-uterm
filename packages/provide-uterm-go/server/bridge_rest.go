//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/base64"
	"errors"
	"fmt"
	"image"
	"io"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/graphical"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/gui"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/vnc"
)

// registerBridgeRESTRoutes wires the REST hijack + worker-control routes (the
// surface the Go client.HijackClient targets). Port of bridge/routes/rest.py +
// rest_workerctl.py. Each route is authenticated then per-path authorized
// (hub_authz.py).
func (s *Server) registerBridgeRESTRoutes(mux *routetable.Table) {
	mux.HandleFunc("POST /worker/{worker_id}/hijack/acquire", s.authenticated(s.handleHijackAcquire))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/heartbeat", s.authenticated(s.handleHijackHeartbeat))
	mux.HandleFunc("GET /worker/{worker_id}/hijack/{hijack_id}/snapshot", s.authenticated(s.handleHijackSnapshot))
	mux.HandleFunc("GET /worker/{worker_id}/hijack/{hijack_id}/events", s.authenticated(s.handleHijackEvents))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/send", s.authenticated(s.handleHijackSend))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/step", s.authenticated(s.handleHijackStep))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/release", s.authenticated(s.handleHijackRelease))

	mux.HandleFunc("POST /worker/{worker_id}/gui/attach", s.authenticated(s.handleGUIAttach))
	mux.HandleFunc("GET /worker/{worker_id}/hijack/{hijack_id}/gui/screenshot", s.authenticated(s.handleHijackGUIScreenshot))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/gui/click", s.authenticated(s.handleHijackGUIClick))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/gui/type", s.authenticated(s.handleHijackGUIType))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/gui/key", s.authenticated(s.handleHijackGUIKey))
	mux.HandleFunc("POST /worker/{worker_id}/hijack/{hijack_id}/gui/drag", s.authenticated(s.handleHijackGUIDrag))
	// Browser human-relay WebSocket (ServeHumanRelay).
	mux.HandleFunc("GET /worker/{worker_id}/hijack/{hijack_id}/gui/vnc", s.authenticated(s.handleHumanVnc))

	s.registerWorkerCtlRoutes(mux)
}

// hubAuthKind is a capability class for a hub route.
type hubAuthKind int

const (
	hubHijack hubAuthKind = iota // session.control.hijack
	hubMode                      // session.control.mode
	hubRead                      // session.read
	hubAdmin                     // require admin
)

// authorizeHubRoute resolves the worker's session definition and enforces the
// per-path capability. Port of hub_authz.require_hub_route_authz. It writes the
// error and returns false on denial; the worker id must already be pattern-valid.
func (s *Server) authorizeHubRoute(w http.ResponseWriter, r *http.Request, workerID string, kind hubAuthKind) bool {
	p := principalOf(r)
	deny := func(status int, detail, reason string) bool {
		s.deps.Hub.EmitTelemetry(r.Context(), "auth.denied", workerID, &p.SubjectID, nil,
			map[string]any{"status": status, "reason": reason})
		detailError(w, status, detail)
		return false
	}
	if kind == hubAdmin {
		if !s.deps.Authz.IsAdmin(p) {
			return deny(http.StatusForbidden, "admin role required", "admin_required")
		}
		if p.TenantID == nil {
			return true // the hub knows workers that no session describes, and says which it does not
		}
	}
	def, ok := s.deps.Registry.GetDefinition(r.Context(), workerID)
	if !ok || !s.deps.Authz.CanKnowOf(p, def) {
		return deny(http.StatusNotFound, "unknown session: "+workerID, "unknown_session")
	}
	if kind == hubAdmin {
		if !s.deps.Authz.Belongs(p, def) {
			return deny(http.StatusForbidden, "admin role required", "admin_required")
		}
		return true
	}
	if kind == hubRead {
		if !s.deps.Authz.CanReadSession(p, def) {
			return deny(http.StatusForbidden, "insufficient privileges", "read_denied")
		}
		return true
	}
	capability := "session.control.hijack"
	if kind == hubMode {
		capability = "session.control.mode"
	}
	if !s.deps.Authz.CanDriveSession(p, def, capability) {
		return deny(http.StatusForbidden, "insufficient privileges", "mutate_denied")
	}
	return true
}

// refuseRate answers a request that comes too soon after the client's last.
func (s *Server) refuseRate(w http.ResponseWriter, r *http.Request, workerID, kind string) {
	s.deps.Hub.Metric(kind+"_rate_limited_total", 1)
	s.deps.Hub.EmitTelemetry(r.Context(), "rate_limit.triggered", workerID, nil, nil,
		map[string]any{"client_id": sourceIP(r), "limit_type": kind})
	bridgeError(w, http.StatusTooManyRequests, "rate_limited")
}

// monoToWall converts a hub monotonic timestamp to wall-clock using the shared
// clock (Python _mono_to_wall).
func (s *Server) monoToWall(mono float64) float64 {
	return s.clock.Wall() + (mono - s.clock.Monotonic())
}

// bridgeParams validates the worker_id (+ optional hijack_id) path params,
// writing a 422 on mismatch. hijackID is "" when the route has no hijack id.
func bridgeParams(w http.ResponseWriter, r *http.Request, withHijack bool) (workerID, hijackID string, ok bool) {
	workerID = r.PathValue("worker_id")
	if !validID(workerID) {
		write422PathParam(w, "worker_id")
		return "", "", false
	}
	if withHijack {
		hijackID = r.PathValue("hijack_id")
		if !hijackIDPattern.MatchString(hijackID) {
			write422PathParam(w, "hijack_id")
			return "", "", false
		}
	}
	return workerID, hijackID, true
}

func (s *Server) handleHijackAcquire(w http.ResponseWriter, r *http.Request) {
	workerID, _, ok := bridgeParams(w, r, false)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubHijack) {
		return
	}
	if !s.deps.Hub.AllowRESTAcquireFor(sourceIP(r)) {
		s.refuseRate(w, r, workerID, "rest_acquire")
		return
	}
	body, ok := optionalBody(w, r)
	if !ok {
		return
	}
	owner := strings.TrimSpace(stringField(body, "owner"))
	if owner == "" {
		owner = "operator"
	}
	leaseS := hubClampLease(intField(body, "lease_s", 90))
	ctx := r.Context()
	_, _ = s.deps.Hub.CleanupExpiredHijack(ctx, workerID)

	hijackID := newHijackID()
	wallNow := s.clock.Wall()
	monoNow := s.clock.Monotonic()
	acquirer := identityOf(principalOf(r))

	okAcq, errKind, err := s.deps.Hub.TryAcquireRestHijack(
		ctx, workerID, owner, leaseS, hijackID, monoNow, &acquirer)
	if err != nil {
		s.hideError(w, detailError, http.StatusInternalServerError, hubOperationFailed, "hijack_acquire_failed", err, "worker_id", workerID)
		return
	}
	if !okAcq {
		if errKind == "already_hijacked" {
			s.deps.Hub.Metric("hijack_conflicts_total", 1)
		}
		bridgeError(w, http.StatusConflict, acquireErrorMessage(errKind))
		return
	}
	s.deps.Hub.Metric("hijack_acquires_total", 1)
	ownerCopy := owner
	s.deps.Hub.NotifyHijackChanged(workerID, true, &ownerCopy)
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_acquired",
		map[string]any{"hijack_id": hijackID, "owner": owner, "lease_s": leaseS})
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"lease_expires_at": wallNow + float64(leaseS),
		"owner":            owner,
	})
}

func (s *Server) handleHijackHeartbeat(w http.ResponseWriter, r *http.Request) {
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
	body, ok := optionalBody(w, r)
	if !ok {
		return
	}
	leaseS := hubClampLease(intField(body, "lease_s", 90))
	newExpires := s.deps.Hub.ExtendHijackLease(workerID, hijackID, hs.Owner, leaseS, s.clock.Monotonic())
	if newExpires == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_heartbeat",
		map[string]any{"hijack_id": hijackID, "lease_s": leaseS})
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"lease_expires_at": s.monoToWall(*newExpires),
	})
}

func (s *Server) handleHijackSnapshot(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubRead) {
		return
	}
	ctx := r.Context()
	hs, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	waitMS := queryInt(r, "wait_ms", 1500, 50, 10000)
	snapshot, _ := s.deps.Hub.WaitForSnapshot(ctx, workerID, hs, waitMS)
	// Holding the lease grants input, not a way around the output policy.
	snapshot, ok = s.redactedSnapshot(w, r, workerID, snapshot)
	if !ok {
		return
	}
	freshExpires := s.deps.Hub.GetFreshHijackExpiry(workerID, hijackID, hs.LeaseExpiresAt)
	leaseExpiresAt := s.monoToWall(freshExpires)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"snapshot":         snapshot,
		"prompt_id":        hub.SnapshotPromptID(snapshot),
		"lease_expires_at": leaseExpiresAt,
	})
}

func (s *Server) handleHijackEvents(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	if !s.authorizeHubRoute(w, r, workerID, hubRead) {
		return
	}
	ctx := r.Context()
	hs, _ := s.deps.Hub.GetRestSession(ctx, workerID, hijackID)
	if hs == nil {
		bridgeError(w, http.StatusNotFound, "Invalid or expired hijack session.")
		return
	}
	afterSeq := queryInt(r, "after_seq", 0, 0, 1<<30)
	limit := queryInt(r, "limit", 200, 1, 2000)
	data := s.deps.Hub.GetHijackEventsData(workerID, hijackID, hs, afterSeq, limit)
	rows, _ := data["rows"].([]map[string]any)
	rows, ok = s.redactedEvents(w, r, workerID, rows)
	if !ok {
		return
	}
	freshExpires, _ := data["fresh_expires"].(float64)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"after_seq":        afterSeq,
		"latest_seq":       data["latest_seq"],
		"min_event_seq":    data["min_event_seq"],
		"has_more":         len(rows) >= limit,
		"events":           rows,
		"lease_expires_at": s.monoToWall(freshExpires),
	})
}

// handleGUIAttach is the canonical registry-backed, tenant-isolated graphical
// attach. Port of C# UtermServer.Gui.cs HandleGuiAttach. The legacy path that
// dialed a litevirt gRPC target straight from the request body (no registry, no
// tenant isolation) is retired: attach now gates on the graphical.session.attach
// capability + session.control.hijack, reads only {target_id}, resolves the
// target through the tenant-scoped registry, and dispatches on its protocol.
func (s *Server) handleGUIAttach(w http.ResponseWriter, r *http.Request) {
	workerID, _, ok := bridgeParams(w, r, false)
	if !ok {
		return
	}
	// From before the session is looked at: one deleted while its console is dialled
	// must not get it.
	over, stop := s.deps.Hub.Registry.UntilSessionEnds(workerID)
	defer stop()
	p := principalOf(r)
	if !s.authorizeHubRoute(w, r, workerID, hubHijack) {
		return
	}
	if !s.deps.Authz.HasCapability(p, "graphical.session.attach") {
		detailError(w, http.StatusForbidden, "insufficient privileges")
		return
	}

	body, _ := anyObject(r) // none is an empty one here
	targetID := strings.TrimSpace(stringField(body, "target_id"))
	if targetID == "" {
		detailError(w, http.StatusUnprocessableEntity, "target_id is required for gui attach")
		return
	}

	// Tenant scope is derived from the authenticated principal, never client input.
	tenant := ""
	if p != nil && p.TenantID != nil {
		tenant = *p.TenantID
	}
	scope, scopeOK := graphical.ScopeForTenant(tenant)
	if !scopeOK {
		detailError(w, http.StatusForbidden, "graphical target access denied")
		return
	}

	target, err := s.deps.GraphicalTargets.Get(scope, targetID)
	if err != nil {
		graphicalRouteError(w, err)
		return
	}
	if target == nil {
		detailError(w, http.StatusNotFound, "target not found")
		return
	}

	attaching, attached := context.WithTimeout(r.Context(), attachLimit)
	defer attached()
	session, closer, cancel, refused := s.buildGraphicalSession(attaching, target)
	if refused != nil {
		if errors.Is(attaching.Err(), context.DeadlineExceeded) {
			s.logger.Info("gui_attach_timed_out", "target", target.TargetID)
			refused = &consoleRefusal{http.StatusBadGateway, attachHandshakeFailed}
		}
		detailError(w, refused.status, refused.detail)
		return
	}

	console := NewGraphicalSessionManager()
	console.Attach(session, closer, cancel)
	if !s.deps.Hub.Registry.AttachConsole(workerID, console, over) {
		bridgeError(w, http.StatusNotFound, "session not found")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "target_id": targetID})
}

// attachLimit is how long attaching to a console may take from looking up its host until
// it is ready, over all addresses of the host; shorter in tests.
var attachLimit = 15 * time.Second

// consoleDialTimeout is how much of that one address of the console has to answer.
const consoleDialTimeout = 10 * time.Second

// What a refused or failed attach tells the caller, matching the reference's
// ATTACH_EGRESS_REFUSED / ATTACH_RFB_FAILED. Fixed text on purpose: the caller
// named a target id, not a host, so the egress guard's reason (which host, and
// whether it resolved to metadata or an internal range) and the dial error
// (which address and port refused) describe the operator's network, not the
// request. Both are logged with the target id instead.
const (
	attachEgressRefused = "invalid endpoint: the target's host is not an allowed destination"
	attachRfbFailed     = "rfb connect failed: the console did not accept a session"
	// litevirt is this port's own protocol, so these have no reference text;
	// they follow the same rule — the gRPC error names the endpoint and the
	// transport's reason, so it is logged rather than returned.
	attachLitevirtFailed  = "litevirt connect failed: the console did not accept a session"
	attachHandshakeFailed = "gui handshake failed: the console did not complete the handshake"
)

// buildGraphicalSession dispatches on the target protocol, returning the live
// session or why there is none. memory, litevirt and rfb are wired; anything else is
// 501.
//
// rfb was 501 here until vnc.RFBClient landed, described then as "a documented
// gap mirroring C#'s 501 for litevirt". That mirror held while the two ports
// had one console protocol each; Python and TypeScript wire rfb now, which left
// this the only served backend that could register an rfb target and never open
// it. litevirt remains the protocol only this port speaks.
func (s *Server) buildGraphicalSession(
	ctx context.Context, target *graphical.Definition,
) (gui.GraphicalSession, io.Closer, context.CancelFunc, *consoleRefusal) {
	protocol := strings.ToLower(strings.TrimSpace(target.Protocol))
	switch protocol {
	case graphical.ProtocolMemory:
		return gui.NewMemoryGraphicalSession(target.Width, target.Height), nil, nil, nil
	case graphical.ProtocolLitevirt:
		return s.buildLitevirtSession(ctx, target)
	case graphical.ProtocolRfb:
		return s.buildRfbSession(ctx, target)
	default:
		return nil, nil, nil, &consoleRefusal{http.StatusNotImplemented, "graphical protocol not supported: " + protocol}
	}
}

// buildRfbSession dials an RFB console for a target, guarding egress first.
func (s *Server) buildRfbSession(
	ctx context.Context, target *graphical.Definition,
) (gui.GraphicalSession, io.Closer, context.CancelFunc, *consoleRefusal) {
	host, port, err := graphical.ParseRfbEndpoint(target.Endpoint)
	if err != nil {
		return nil, nil, nil, &consoleRefusal{http.StatusForbidden, "invalid endpoint: " + err.Error()}
	}

	addresses, refused := s.checkedConsoleAddresses(ctx, target, host)
	if refused != nil {
		return nil, nil, nil, refused
	}

	client, err := vnc.DialRFB(ctx, host, port, func(ctx context.Context, network, address string) (net.Conn, error) {
		return egress.DialFirst(ctx, dialConsole, network, address, addresses, consoleDialTimeout)
	})
	if err != nil {
		// The registry entry is valid and the console is not answering, so this
		// is a gateway failure rather than a bad request.
		s.logger.Info("gui_attach_rfb_failed", "target", target.TargetID, "error", err.Error())
		return nil, nil, nil, &consoleRefusal{http.StatusBadGateway, attachRfbFailed}
	}
	return client, client, nil, nil
}

// buildLitevirtSession dials the target's gRPC endpoint and starts the headless
// AI VNC client, now driven entirely from the registry-backed target (endpoint +
// config.vm_name) rather than from client-supplied request fields.
func (s *Server) buildLitevirtSession(
	ctx context.Context, target *graphical.Definition,
) (gui.GraphicalSession, io.Closer, context.CancelFunc, *consoleRefusal) {
	cc, vmName, refused := s.dialLitevirtTarget(ctx, target)
	if refused != nil {
		return nil, nil, nil, refused
	}

	running, cancel := context.WithCancel(context.Background())
	inTime := context.AfterFunc(ctx, cancel)
	client, err := newLitevirtSession(running, cc, vmName)
	if err != nil {
		cancel()
		_ = cc.Close()
		s.logger.Info("gui_attach_litevirt_failed", "target", target.TargetID, "error", err.Error())
		return nil, nil, nil, &consoleRefusal{http.StatusInternalServerError, attachLitevirtFailed}
	}
	done := make(chan error, 1)
	go func() {
		done <- client.RunHandshakeAndLoop()
	}()
	// Wait for RFB ServerInit readiness (or early failure) before returning ok.
	if err := client.WaitReady(ctx); err != nil || !inTime() {
		cancel()
		_ = cc.Close()
		// Drain the loop goroutine.
		select {
		case <-done:
		case <-time.After(litevirtDrainTimeout):
		}
		s.logger.Info("gui_attach_handshake_failed", "target", target.TargetID, "error", errors.Join(err, ctx.Err()))
		return nil, nil, nil, &consoleRefusal{http.StatusBadGateway, attachHandshakeFailed}
	}
	// Keep the loop running; cancel closes the stream. Connection close is
	// owned by GraphicalSessionManager via the returned closer.
	go func() {
		err := <-done
		if err != nil {
			s.logger.Warn("gui loop exited", "error", err)
		}
		cancel()
	}()
	return client, cc, cancel, nil
}

func (s *Server) handleHijackGUIScreenshot(w http.ResponseWriter, r *http.Request) {
	workerID, hijackID, ok := bridgeParams(w, r, true)
	if !ok {
		return
	}
	hs, sess, ok := s.leasedGraphicalSession(w, r, workerID, hijackID, hubRead)
	if !ok {
		return
	}
	img, err := sess.Screenshot()
	if err != nil {
		s.hideError(w, bridgeError, http.StatusInternalServerError, guiOperationFailed, "gui_screenshot_failed", err, "worker_id", workerID)
		return
	}
	// gui.EncodeImage, not image/png: a screenshot is a wire format, and the
	// stdlib encoder picks its own colour type, row filters and compression
	// level, none of which match what the Python, TypeScript and C# ports emit.
	shot, err := gui.EncodeImage(img)
	if err != nil {
		bridgeError(w, http.StatusInternalServerError, "screenshot encode failed")
		return
	}
	freshExpires := s.deps.Hub.GetFreshHijackExpiry(workerID, hijackID, hs.LeaseExpiresAt)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":               true,
		"worker_id":        workerID,
		"hijack_id":        hijackID,
		"screenshot":       base64.StdEncoding.EncodeToString(shot),
		"lease_expires_at": s.monoToWall(freshExpires),
	})
}

// requireGraphicalSession returns the graphical session behind the caller's own
// lease, for a route that drives it, or writes the refusal.
func (s *Server) requireGraphicalSession(w http.ResponseWriter, r *http.Request, workerID, hijackID string) (gui.GraphicalSession, bool) {
	_, sess, ok := s.leasedGraphicalSession(w, r, workerID, hijackID, hubHijack)
	return sess, ok
}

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
	body, _ := anyObject(r) // none is an empty one here
	x := intField(body, "x", 0)
	y := intField(body, "y", 0)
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
		detailError(w, http.StatusUnprocessableEntity, "invalid button: must be left, middle, or right")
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
	body, _ := anyObject(r) // none is an empty one here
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
	body, _ := anyObject(r) // none is an empty one here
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
	body, _ := anyObject(r) // none is an empty one here
	startX := intField(body, "start_x", 0)
	startY := intField(body, "start_y", 0)
	endX := intField(body, "end_x", 0)
	endY := intField(body, "end_y", 0)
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
	writeJSON(w, http.StatusOK, map[string]any{"ok": true})
}

type GraphicalSessionManager struct {
	mu     sync.RWMutex
	sess   gui.GraphicalSession
	closer io.Closer
	cancel context.CancelFunc
}

func NewGraphicalSessionManager() *GraphicalSessionManager {
	return &GraphicalSessionManager{}
}

func (m *GraphicalSessionManager) Attach(sess gui.GraphicalSession, closer io.Closer, cancel context.CancelFunc) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.sess = sess
	m.closer = closer
	m.cancel = cancel
}

func (m *GraphicalSessionManager) Close() error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.cancel != nil {
		m.cancel()
		m.cancel = nil
	}
	if m.closer != nil {
		_ = m.closer.Close()
		m.closer = nil
	}
	return nil
}

func (m *GraphicalSessionManager) Screenshot() (image.Image, error) {
	m.mu.RLock()
	defer m.mu.RUnlock()
	if m.sess == nil {
		return nil, fmt.Errorf("no graphical session")
	}
	return m.sess.Screenshot()
}

func (m *GraphicalSessionManager) InjectPointer(x, y int, buttonMask uint8) error {
	m.mu.RLock()
	defer m.mu.RUnlock()
	if m.sess == nil {
		return fmt.Errorf("no graphical session")
	}
	return m.sess.InjectPointer(x, y, buttonMask)
}

func (m *GraphicalSessionManager) InjectKey(keySym uint32, down bool) error {
	m.mu.RLock()
	defer m.mu.RUnlock()
	if m.sess == nil {
		return fmt.Errorf("no graphical session")
	}
	return m.sess.InjectKey(keySym, down)
}
