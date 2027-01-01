//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"time"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/bridge"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/wsalive"
)

// registerWSRoutes wires the worker + browser + tunnel WebSocket endpoints.
func (s *Server) registerWSRoutes(mux *routetable.Table) {
	mux.HandleFunc("/ws/worker/{worker_id}/term", observe("ws.worker", s.handleWorkerWS))
	mux.HandleFunc("/ws/browser/{worker_id}/term", observe("ws.browser", s.handleBrowserWS))
	s.registerTunnelWS(mux)
}

// bearerToken extracts the token from an "Authorization: Bearer <t>" header.
func bearerToken(r *http.Request) string {
	auth := r.Header.Get("Authorization")
	if strings.HasPrefix(auth, "Bearer ") {
		return strings.TrimSpace(strings.TrimPrefix(auth, "Bearer "))
	}
	return ""
}

// handleWorkerWS serves /ws/worker/{id}/term — the endpoint bridge.TermBridge
// dials. Port of ws_worker_term.
func (s *Server) handleWorkerWS(w http.ResponseWriter, r *http.Request) {
	workerID := r.PathValue("worker_id")
	if !validID(workerID) {
		http.NotFound(w, r)
		return
	}
	// Worker-token auth BEFORE the upgrade. This used to accept first and then
	// close 1008, on the stated grounds of "matching the Python
	// accept-before-close ordering" — but Python does not do that: it refuses
	// the handshake before accept, and an unauthenticated client measures 401
	// there while it measured a completed-then-closed socket here. Refusing
	// pre-upgrade costs no upgrade, leaves no half-open socket, and matches both
	// the C# port and this server's own HTTP paths, which already answer 401
	// "authentication required" (middleware.go, routes_api.go,
	// bridge_rest_gui_vnc.go).
	if !s.deps.Hub.AdmitsWorker(bearerToken(r)) {
		detailError(w, http.StatusUnauthorized, "authentication required")
		return
	}
	arrival := s.deps.Hub.NextArrival()
	conn, handled, err := s.sockets.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true})
	if err != nil {
		return
	}
	defer handled()
	conn.SetReadLimit(int64(s.deps.Hub.MaxWSMessageBytes()))
	wc := &workerConn{wsBase{conn: conn}}

	// A background context outlives the request so deregistration completes even
	// after the socket is torn down.
	bg := context.Background()
	prevHijacked, err := s.deps.Hub.RegisterWorkerWithTransport(bg, workerID, wc, false, arrival)
	if err != nil {
		s.refuseWorker(conn, workerID, err)
		return
	}
	s.deps.Hub.State.TouchActivity(workerID)
	if prevHijacked {
		s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
		_ = s.deps.Hub.BroadcastHijackState(bg, workerID)
	}
	_ = s.deps.Hub.Broadcast(bg, workerID, workerPresenceFrame("worker_connected", workerID, s.clock.Wall()))
	_ = s.deps.Hub.RequestSnapshot(bg, workerID)

	cleanupCtx, cancelCleanup := context.WithCancel(bg)
	go s.periodicHijackCleanup(cleanupCtx, workerID)

	s.workerRecvLoop(r.Context(), conn, workerID, wc)

	cancelCleanup()
	shouldBroadcast, wasHijacked := s.deps.Hub.DeregisterWorker(bg, workerID, wc)
	if shouldBroadcast {
		s.deps.Hub.Metric("ws_disconnect_total", 1)
		s.deps.Hub.Metric("ws_disconnect_worker_total", 1)
		_ = s.deps.Hub.Broadcast(bg, workerID, workerPresenceFrame("worker_disconnected", workerID, s.clock.Wall()))
		if wasHijacked {
			s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
			_ = s.deps.Hub.BroadcastHijackState(bg, workerID)
		}
	}
	_ = s.deps.Hub.PruneIfIdle(bg, workerID)
}

// refuseWorker hangs up on a worker that was not registered. One that a newer
// connection of it has replaced is told goodbye, like one that is replaced later.
func (s *Server) refuseWorker(conn *websocket.Conn, workerID string, why error) {
	if errors.Is(why, hub.ErrWorkerReplaced) {
		s.logger.Info("worker_replaced_before_registration", "worker_id", workerID)
		_ = conn.Close(bridge.WorkerReplacedCloseCode, bridge.WorkerReplacedReason)
		return
	}
	_ = conn.Close(websocket.StatusPolicyViolation, "worker registration rejected")
}

// workerRecvLoop reads and dispatches inbound worker frames until the socket
// closes. Port of the ws_worker_term recv loop.
func (s *Server) workerRecvLoop(ctx context.Context, conn *websocket.Conn, workerID string, wc *workerConn) {
	recording := s.workerRecording(workerID, wc)
	if recording != nil {
		defer recording.Close()
	}
	dec := controlchannel.NewDecoder(controlchannel.DecoderOptions{MaxControlPayloadBytes: s.deps.Hub.MaxWSMessageBytes()})
	bg := context.Background()
	for {
		msgType, raw, err := wsalive.Read(ctx, conn)
		if err != nil {
			return
		}
		if !s.deps.Hub.IsActiveWorker(bg, workerID, wc) {
			hub.CloseReplaced(bg, wc)
			return
		}
		var chunk string
		if msgType == websocket.MessageBinary {
			chunk = controlchannel.WSBytesToChannelStr(raw)
		} else {
			chunk = string(raw)
		}
		events, ferr := dec.Feed(chunk)
		if ferr != nil {
			_ = conn.Close(websocket.StatusUnsupportedData, ferr.Error())
			return
		}
		for _, ev := range events {
			switch e := ev.(type) {
			case controlchannel.DataChunk:
				if e.Data != "" {
					s.deps.Hub.State.TouchActivity(workerID)
					frame := map[string]any{"type": "term", "data": e.Data, "ts": s.clock.Wall()}
					if recording != nil {
						recording.Record(ctx, frame)
					}
					_ = s.deps.Hub.Broadcast(bg, workerID, frame)
					_, _ = s.deps.Hub.AppendEventData(bg, workerID, "term", map[string]any{"data": e.Data})
				}
			case controlchannel.ControlChunk:
				if s.dispatchWorkerControl(bg, wc, workerID, e, recording) {
					return
				}
			}
		}
	}
}

// dispatchWorkerControl handles one inbound worker control frame. It returns
// true when the caller should stop the recv loop (protocol mismatch, or a bad
// frame that is not to be put up with).
func (s *Server) dispatchWorkerControl(ctx context.Context, wc *workerConn, workerID string, control controlchannel.ControlChunk, recording WorkerRecording) bool {
	msg := control.Control
	mtype, _ := msg["type"].(string)
	switch mtype {
	case "worker_hello":
		return s.handleWorkerHello(ctx, wc, workerID, msg)
	case "snapshot", "analysis", "status":
	default:
		// Other control types are ignored (Python logs + drops them).
		return false
	}
	frame, err := buildWorkerFrame(msg, control.Text, s.clock.Wall())
	if err != nil {
		return s.isolateWorkerFrame(ctx, wc, workerID, err)
	}
	if mtype == "snapshot" {
		if s.deps.Hub.HasOutputPolicy() {
			delete(frame, "ansi_repaint")
		}
		if recording != nil {
			recording.Record(ctx, frame)
		}
		if hub.IsForThoseWhoWait(msg["req_id"]) {
			_ = s.deps.Hub.ShowThoseWhoWait(ctx, workerID, wc, frame)
			return false
		}
		s.showSnapshot(ctx, workerID, wc, frame)
		return false
	}
	_ = s.deps.Hub.Broadcast(ctx, workerID, frame)
	if mtype == "status" {
		_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "worker_status", map[string]any{"status": frame})
	}
	return false
}

// isolateWorkerFrame does with a bad frame what worker_frame_on_invalid says:
// drop it, or hang up on the worker, which is to return true.
func (s *Server) isolateWorkerFrame(ctx context.Context, wc *workerConn, workerID string, cause error) bool {
	s.deps.Hub.Metric("ws_worker_frame_invalid_total", 1)
	if s.deps.Hub.WorkerFrameOnInvalid() != "reject" {
		s.logger.Debug("ws_worker_frame_invalid_drop", "worker_id", workerID, "error", cause)
		return false
	}
	s.logger.Warn("ws_worker_frame_invalid_reject", "worker_id", workerID, "error", cause)
	const reason = "invalid_frame"
	// Two texts always encode.
	payload, _ := controlchannel.EncodeControlFrame(map[string]any{"type": "error", "reason": reason})
	_ = wc.SendText(ctx, payload)
	_ = wc.conn.Close(websocket.StatusUnsupportedData, reason)
	return true
}

// showSnapshot keeps a screen that worker sent and shows it to the viewers.
func (s *Server) showSnapshot(ctx context.Context, workerID string, worker hub.WorkerWS, snapshot map[string]any) {
	if committed := s.deps.Hub.CommitSnapshot(workerID, worker, snapshot); committed != nil {
		_ = s.deps.Hub.Broadcast(ctx, workerID, committed)
	}
}

// handleWorkerHello negotiates protocol + applies input mode. Returns true when
// the recv loop should stop (protocol mismatch → 1002 close). Port of
// _handle_worker_hello.
func (s *Server) handleWorkerHello(ctx context.Context, wc *workerConn, workerID string, msg map[string]any) bool {
	selected, err := bridge.NegotiateFromHello(msg)
	if err != nil {
		clientMin, clientMax := bridge.ParseClientRange(msg)
		ef := frames.ErrorFrame{
			Type:      frames.TypeError,
			Message:   "protocol_mismatch",
			Reason:    frames.Ptr("protocol_mismatch"),
			ClientMin: frames.Ptr(clientMin),
			ClientMax: frames.Ptr(clientMax),
			ServerMin: frames.Ptr(bridge.MinProtocolVersion),
			ServerMax: frames.Ptr(bridge.MaxProtocolVersion),
		}
		if payload, encErr := encodeFrameControl(ef); encErr == nil {
			_ = wc.SendText(ctx, payload)
		}
		_ = wc.conn.Close(websocket.StatusProtocolError, "protocol_mismatch")
		return true
	}
	mode, _ := msg["input_mode"].(string)
	if mode == "hijack" || mode == "open" {
		mode = s.workerInputMode(ctx, workerID, mode)
		if applied, _ := s.deps.Hub.SetWorkerHello(ctx, workerID, mode, &selected); applied {
			_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
		}
	}
	return false
}

// periodicHijackCleanup runs CleanupExpiredHijack every second while a WS
// handler is active, or every s.hijackCleanupInterval when a test has set one. Port
// of _periodic_hijack_cleanup.
func (s *Server) periodicHijackCleanup(ctx context.Context, workerID string) {
	interval := time.Second
	if s.hijackCleanupInterval > 0 {
		interval = s.hijackCleanupInterval
	}
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			s.deckTurn(workerID, nil, nil)
			_, _ = s.deps.Hub.CleanupExpiredHijack(context.Background(), workerID)
		}
	}
}

// workerPresenceFrame builds a worker_connected / worker_disconnected frame map.
func workerPresenceFrame(kind, workerID string, ts float64) map[string]any {
	return map[string]any{"type": kind, "worker_id": workerID, "ts": ts}
}

// A configured external terminal only accepts input under a lease.
func (s *Server) workerInputMode(ctx context.Context, id, mode string) string {
	if mode == "open" && s.deps.Registry != nil {
		if def, ok := s.deps.Registry.GetDefinition(ctx, id); ok && def.ConnectorType == "external" {
			return "hijack"
		}
	}
	return mode
}
