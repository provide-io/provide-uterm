//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

// dispatchBrowserMessage handles one inbound browser control/input frame and
// returns the (possibly updated) hijack-ownership flag. Port of the core of
// dispatch_browser_event + handle_browser_message.
func (s *Server) dispatchBrowserMessage(ctx context.Context, conn *websocket.Conn, workerID string, bc *browserConn, role string, canHijack, owned bool, msg map[string]any) bool {
	mtype, _ := msg["type"].(string)
	switch mtype {
	case "input":
		s.deckTurn(workerID, bc, msg)
		s.browserInput(ctx, workerID, bc, msg)
	case "hijack_request":
		return s.browserHijackRequest(ctx, conn, workerID, bc, role, owned)
	case "hijack_release":
		return s.browserHijackRelease(ctx, workerID, bc, owned)
	case "hijack_step":
		s.browserHijackStep(ctx, workerID, bc)
	case "snapshot_req":
		// During somebody else's hijack it would disturb what that one waits for.
		if s.deps.Hub.TouchIfOwner(workerID, bc) != nil || !s.deps.Hub.CheckStillHijacked(workerID) {
			_ = s.deps.Hub.RequestSnapshot(ctx, workerID)
		}
	case "analyze_req":
		if s.deps.Hub.TouchIfOwner(workerID, bc) != nil {
			_ = s.deps.Hub.RequestAnalysis(ctx, workerID)
		}
	case "http_action", "http_intercept_toggle", "http_inspect_toggle":
		_, _ = s.deps.Hub.SendBrowserOwnedInput(ctx, workerID, bc, msg) // the hub knows who may
	case "heartbeat":
		s.browserHeartbeat(ctx, conn, workerID, bc)
	case "resume":
		return s.browserResume(ctx, workerID, bc, role, owned, msg)
	case "ping":
		s.writeFrame(ctx, bc, frames.PongFrame{Type: frames.TypePong, TS: frames.Ptr(s.clock.Wall())})
	case "presence_update", "queued_input", "control_request":
		s.deckHandle(workerID, bc, msg)
	case "fanout_send":
		s.browserFanoutSend(ctx, bc, msg)
	}
	return owned
}

// resumedRole is the role that a browser with role comes back with when its
// token was issued for another one: the lower of the two.
func resumedRole(role, issuedFor string) string {
	if issuedFor == "viewer" || (issuedFor == "operator" && role == "admin") {
		return issuedFor
	}
	return role
}

// sameSession reports whether the session that a resume token was issued for is
// still there, and not one made since under its id. One of the configuration is the same
// as before a restart, though it was made anew with this server.
func (s *Server) sameSession(ctx context.Context, token *hub.ResumeSession) bool {
	def, ok := s.deps.Registry.GetDefinition(ctx, token.WorkerID)
	if configured, is := s.configuredAt[token.WorkerID]; ok && is && def.CreatedAt.Equal(configured) {
		return true
	}
	return ok && float64(def.CreatedAt.UnixNano())/1e9 <= token.WallCreatedAt
}

// browserResume exchanges a resume token for the role and, if it was held when
// the token's browser went, the hijack: the browser is said hello to again, with
// a new token. A token is good for one resume, and one that did not come to
// pass leaves it good, unless somebody else shows it. Returns whether bc owns the
// hijack now. Port of _handle_resume.
func (s *Server) browserResume(ctx context.Context, workerID string, bc *browserConn, role string, owned bool, msg map[string]any) bool {
	store := s.deps.Hub.ResumeStore()
	if store == nil {
		return owned
	}
	refuse := func(reason string) bool {
		s.logger.Warn("terminal.resume.failed", "worker_id", workerID, "reason", reason)
		return owned
	}
	oldTok, _ := msg["token"].(string)
	if oldTok == "" {
		return refuse("token_malformed")
	}
	opCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	if err := s.deps.Hub.WaitResumeTokenReady(opCtx, oldTok, bc); err != nil {
		return refuse("token_in_use")
	}
	session, err := store.Get(opCtx, oldTok)
	if err == nil && session != nil && session.Holder != bc.ResumeHolder() {
		// Whoever else shows it has seen it: from then on it is good for nobody.
		_ = store.Revoke(opCtx, oldTok)
		return refuse("another_holder")
	}
	if err != nil || session == nil || session.WorkerID != workerID {
		return refuse("token_invalid")
	}
	if session.WasHijackOwner && s.deps.Hub.IsCurrentDashboardOwner(workerID, bc) {
		return owned
	}
	if !s.sameSession(opCtx, session) {
		return refuse("session_replaced")
	}

	// What can fail comes before the token is used up.
	role = resumedRole(role, session.Role)
	reclaimed := false
	if session.WasHijackOwner && role == "admin" {
		var competing bool
		reclaimed, competing = s.deps.Hub.ReclaimWsHijack(opCtx, workerID, bc)
		if !reclaimed && !s.deps.Hub.IsInputOpenMode(workerID) && (!competing || !s.cfg.AllowStaleOwnerRoleResume) {
			return refuse("hijack_not_reclaimed")
		}
	}
	newTok, err := s.exchangeResumeToken(opCtx, bc, store, session, role)
	if err != nil {
		if reclaimed {
			_, _, _ = s.deps.Hub.ReleaseWsHijack(ctx, workerID, bc)
		}
		return refuse(err.Error())
	}

	s.deps.Hub.SetBrowserRole(ctx, workerID, bc, role)
	state := s.deps.Hub.RegisterBrowserStateSnapshot(workerID, bc) // never nil
	state["resume_token"] = newTok
	hello := s.buildHelloFrame(workerID, role, role == "admin", state)
	hello.Resumed = frames.Ptr(true)
	s.writeFrame(ctx, bc, hello)
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	if reclaimed {
		s.deps.Hub.NotifyHijackChanged(workerID, true, frames.Ptr("dashboard"))
		_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "hijack_acquired", map[string]any{"owner": "dashboard_resume"})
	}
	return reclaimed
}

// exchangeResumeToken uses up the token of session and gives bc another. The new
// one comes first: with none to be had, the old one stays good.
func (s *Server) exchangeResumeToken(ctx context.Context, bc *browserConn, store hub.ResumeTokenStore, session *hub.ResumeSession, role string) (string, error) {
	token, err := store.Create(ctx, session.WorkerID, role, s.deps.Hub.ResumeTTLS(), session.Holder)
	if err != nil {
		return "", err
	}
	consumed, err := store.Consume(ctx, session.Token)
	if err == nil && consumed == nil {
		err = errors.New("token_invalid")
	}
	if err == nil {
		err = s.deps.Hub.ReplaceBrowserResumeToken(ctx, bc, token)
	}
	if err != nil {
		_ = store.Revoke(ctx, token)
		return "", err
	}
	return token, nil
}

// browserInput forwards keystrokes to the worker through the input-approval
// pipeline (hold/park/resume + policy gate). See browserInputGated.
func (s *Server) browserInput(ctx context.Context, workerID string, bc *browserConn, msg map[string]any) {
	s.browserInputGated(ctx, workerID, bc, msg)
}

// browserHijackRequest acquires the WS hijack lease (admin only).
func (s *Server) browserHijackRequest(ctx context.Context, conn *websocket.Conn, workerID string, bc *browserConn, role string, owned bool) bool {
	if role != "admin" {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame("Hijack requires admin role."))
		return owned
	}
	ok, reason := s.deps.Hub.AcquireWsHijackAndPause(ctx, workerID, bc)
	if !ok {
		if reason == "already_hijacked" {
			s.deps.Hub.Metric("hijack_conflicts_total", 1)
		}
		s.writeFrame(ctx, bc, frames.MakeErrorFrame(wsHijackErrorMessage(reason)))
		if reason != "open_mode" {
			s.writeFrame(ctx, bc, s.deps.Hub.HijackStateMsgFor(ctx, workerID, bc))
		}
		return owned
	}
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	s.deps.Hub.Metric("hijack_acquires_total", 1)
	s.deps.Hub.NotifyHijackChanged(workerID, true, frames.Ptr("dashboard"))
	s.recordDashboard(ctx, workerID, "hijack_acquired")
	return true
}

// recordDashboard has the session's events say what a dashboard did.
func (s *Server) recordDashboard(ctx context.Context, workerID, event string) {
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, event, map[string]any{"owner": "dashboard_ws"})
}

// browserHijackStep lets the worker take one step. Only the browser that holds
// the hijack may: that of an open session may type, and no more.
func (s *Server) browserHijackStep(ctx context.Context, workerID string, bc *browserConn) {
	if !s.deps.Hub.IsCurrentDashboardOwner(workerID, bc) {
		return
	}
	result, _ := s.deps.Hub.SendBrowserOwnedInput(ctx, workerID, bc,
		controlMsg("step", "dashboard", 0, s.clock.Wall(), ""))
	if !result.Sent {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame(whyNotSent(result)))
		return
	}
	s.deps.Hub.Metric("hijack_steps_total", 1)
	s.recordDashboard(ctx, workerID, "hijack_step")
}

// browserHijackRelease releases the WS hijack lease, resuming the worker when no
// other lease keeps it paused. A worker that cannot be told is released all the
// same. Returns whether bc owns the hijack now.
func (s *Server) browserHijackRelease(ctx context.Context, workerID string, bc *browserConn, owned bool) bool {
	released, restActive, _ := s.deps.Hub.ReleaseWsHijack(ctx, workerID, bc)
	if !released {
		return owned
	}
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
	if !restActive {
		s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
	}
	s.deps.Hub.Metric("hijack_releases_total", 1)
	s.recordDashboard(ctx, workerID, "hijack_released")
	return false
}

// browserHeartbeat refreshes the lease if this browser owns it and acks.
func (s *Server) browserHeartbeat(ctx context.Context, conn *websocket.Conn, workerID string, bc *browserConn) {
	newExp := s.deps.Hub.TouchIfOwner(workerID, bc)
	if newExp == nil {
		return
	}
	s.writeFrame(ctx, bc, frames.HeartbeatAckFrame{
		Type:           frames.TypeHeartbeatAck,
		LeaseExpiresAt: s.monoToWall(*newExp),
		TS:             frames.Ptr(s.clock.Wall()),
	})
	_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
}

// writeFrame encodes v as a control frame and writes it, ignoring errors (a
// failed write means the socket is gone; the recv loop will observe it).
func (s *Server) writeFrame(ctx context.Context, bc *browserConn, v any) {
	payload, err := encodeFrameControl(v)
	if err != nil {
		return
	}
	_ = bc.SendText(ctx, payload)
}

// wsHijackErrorMessage maps a WS-hijack acquire failure reason to its message.
func wsHijackErrorMessage(reason string) string {
	switch reason {
	case "no_worker":
		return "No worker connected for this session."
	case "open_mode":
		return "Hijack not available in open input mode."
	default:
		return "Already hijacked by another client."
	}
}
