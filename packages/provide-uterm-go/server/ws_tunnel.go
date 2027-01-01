//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/coder/websocket"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/routetable"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/withdrawal"
)

// registerTunnelWS wires GET/WS /tunnel/{worker_id} — binary tunnel protocol
// (Python tunnel/fastapi_routes.register_tunnel_routes).
func (s *Server) registerTunnelWS(mux *routetable.Table) {
	mux.HandleFunc("/tunnel/{worker_id}", observe("ws.tunnel", s.handleTunnelWS))
}

// tunnelWorkerAuthorized reports whether the caller of r may be workerID's
// tunnel agent: it holds the server's worker token or, while that is live, the
// worker token the tunnel was created with. A tunnel without a token of its own
// takes whom the hub takes as a worker. tokenHash is what the tunnel's own token hashes
// to if they came with that, and nothing that becomes of it is about anybody else. Port of
// resolve_tunnel_ws_worker_principal and the check in tunnel/fastapi_routes.ws_tunnel.
func (s *Server) tunnelWorkerAuthorized(r *http.Request, workerID string) (tokenHash string, ok bool) {
	provided := bearerToken(r)
	entry, has := s.deps.TunnelStore.GetToken(workerID)
	switch {
	case !has:
		return "", s.deps.Hub.AdmitsWorker(provided)
	case s.deps.Hub.IsWorkerToken(provided):
		return "", true
	case s.tunnelTokensLive(r, workerID, entry) && tunnel.VerifyToken(provided, entry.WorkerTokenHash):
		return entry.WorkerTokenHash, true
	}
	return "", false
}

// handleTunnelWS accepts a tunnel agent, registers it as the worker, and fans
// CHANNEL_HTTP JSON frames out to browsers as control frames (inspect e2e).
func (s *Server) handleTunnelWS(w http.ResponseWriter, r *http.Request) {
	workerID := r.PathValue("worker_id")
	if !validID(workerID) {
		http.NotFound(w, r)
		return
	}
	visit := s.visits.Open(workerID, withdrawal.Agent)
	defer visit.Close()
	// Before the upgrade, same ordering as handleWorkerWS.
	tokenHash, ok := s.tunnelWorkerAuthorized(r, workerID)
	if !ok {
		detailError(w, http.StatusUnauthorized, "authentication required")
		return
	}
	if tokenHash == "" {
		visit.Close()
	} else {
		visit.LetIn(withdrawal.Held{TokenHash: tokenHash})
	}
	arrival := s.deps.Hub.NextArrival()
	conn, handled, err := s.sockets.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true})
	if err != nil {
		return
	}
	defer handled()
	conn.SetReadLimit(int64(s.deps.Hub.MaxWSMessageBytes()))
	wc := &tunnelWorkerConn{wsBase: wsBase{conn: conn, visit: visit}}
	defer wc.tellWhy()
	s.visits.Settle(visit)
	if wc.hasEnded() {
		return
	}

	bg := context.Background()
	prevHijacked, err := s.deps.Hub.RegisterWorkerWithTransport(bg, workerID, wc, true, arrival)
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

	cleanupCtx, cancelCleanup := context.WithCancel(bg)
	go s.periodicHijackCleanup(cleanupCtx, workerID)

	output := terminalText{}
	s.tunnelRecvLoop(r.Context(), workerID, wc, output)

	cancelCleanup()
	shouldBroadcast, wasHijacked := s.deps.Hub.DeregisterWorker(bg, workerID, wc)
	if shouldBroadcast {
		s.deps.Hub.Metric("ws_disconnect_total", 1)
		s.deps.Hub.Metric("ws_disconnect_worker_total", 1)
		if wasHijacked {
			s.deps.Hub.NotifyHijackChanged(workerID, false, nil)
			_ = s.deps.Hub.BroadcastHijackState(bg, workerID)
		}
		s.showTunnelOutput(bg, workerID, nil, output.endAll())
		_ = s.deps.Hub.Broadcast(bg, workerID, workerPresenceFrame("worker_disconnected", workerID, s.clock.Wall()))
	}
	_ = s.deps.Hub.PruneIfIdle(bg, workerID)
}

// tunnelRecvLoop reads binary tunnel frames until the socket closes.
func (s *Server) tunnelRecvLoop(ctx context.Context, workerID string, wc *tunnelWorkerConn, output terminalText) {
	bg := context.Background()
	max := s.deps.Hub.MaxWSMessageBytes()
	entry, has := s.deps.TunnelStore.GetToken(workerID)
	show := func(channel byte, text string) {
		var share hub.WorkerWS
		if channel == tunnelclient.ChannelData && (!has || entry.TunnelType == "terminal" || entry.TunnelType == "") {
			share = wc
		}
		s.showTunnelOutput(bg, workerID, share, text)
	}
	for {
		// Read only ever yields text or binary data messages (control frames
		// are handled inside the library), and both carry tunnel frames.
		_, raw, err := wc.read(ctx)
		if err != nil {
			return
		}
		if !s.deps.Hub.IsActiveWorker(bg, workerID, wc) {
			hub.CloseReplaced(bg, wc)
			return
		}
		if len(raw) > max || len(raw) < 2 {
			continue
		}
		// DecodeFrame fails only below two bytes, which was skipped above.
		frame, _ := tunnelclient.DecodeFrame(raw)
		if frame.IsControl() {
			s.handleTunnelControl(bg, workerID, wc, frame.Payload)
			continue
		}
		if frame.IsEOF() {
			show(frame.Channel, output.end(frame.Channel))
			continue
		}
		if frame.Channel == tunnelclient.ChannelHTTP {
			httpMsg, err := httpMessage(frame.Payload)
			if err != nil {
				s.logger.Warn("tunnel_bad_http_frame", "worker_id", workerID, "error", err)
				continue
			}
			_ = s.deps.Hub.Broadcast(bg, workerID, httpMsg)
			evType, _ := httpMsg["type"].(string)
			if _, typed := httpMsg["type"]; !typed {
				evType = "http"
			}
			_, _ = s.deps.Hub.AppendEventData(bg, workerID, evType, httpMsg)
			s.deps.Hub.State.TouchActivity(workerID)
			continue
		}
		show(frame.Channel, output.more(frame.Channel, frame.Payload))
	}
}

// showTunnelOutput shows the browsers what a tunnel's terminal printed.
func (s *Server) showTunnelOutput(ctx context.Context, workerID string, share hub.WorkerWS, text string) {
	if text == "" {
		return
	}
	s.deps.Hub.State.TouchActivity(workerID)
	if share != nil {
		_ = s.deps.Hub.BroadcastShare(ctx, workerID, share, text, s.clock.Wall())
	} else {
		_ = s.deps.Hub.Broadcast(ctx, workerID, map[string]any{"type": "term", "data": text, "ts": s.clock.Wall()})
	}
	_, _ = s.deps.Hub.AppendEventData(ctx, workerID, "term", map[string]any{"data": text})
}

// terminalText is the text of a tunnel's channels, whose bytes are cut into frames
// anywhere. The bytes of a character that is not whole yet wait for the next frame of
// their channel. What is no UTF-8 becomes a replacement character. Port of
// _TerminalText.
type terminalText map[byte]*screen.UTF8Decoder

func (t terminalText) more(channel byte, payload []byte) string {
	decoder := t[channel]
	if decoder == nil {
		decoder = &screen.UTF8Decoder{}
		t[channel] = decoder
	}
	return decoder.Decode(payload)
}

// end is what is left of channel, which begins anew if it goes on.
func (t terminalText) end(channel byte) string {
	decoder := t[channel]
	if decoder == nil {
		return ""
	}
	return decoder.End()
}

func (t terminalText) endAll() string {
	text := ""
	for _, decoder := range t {
		text += decoder.End()
	}
	return text
}

// httpMessage is the message of an HTTP frame, as it goes to the viewers. One that
// they could not read is an error, for it would end their connections: one that is
// no object, holds a number that is not finite or half of a character, nests too
// deep or is too long. So is one of a type that is not HTTP's: the viewers would
// take it for the server's own word. Port of _http_message.
func httpMessage(payload []byte) (map[string]any, error) {
	message, err := tunnelclient.DecodeControl(payload)
	if err != nil {
		return nil, err
	}
	if kind, typed := message["type"]; typed {
		if text, _ := kind.(string); !strings.HasPrefix(text, "http") {
			return nil, errors.New("type: not one of HTTP's")
		}
	}
	if controlchannel.HasLoneSurrogate(string(payload)) {
		return nil, errHalfCharacter
	}
	message["_channel"] = "http"
	frame, _ := controlchannel.EncodeControlFrame(message) // as it was decoded
	if _, err := controlchannel.NewDecoder(controlchannel.DecoderOptions{}).Feed(frame); err != nil {
		return nil, err
	}
	return message, nil
}

func (s *Server) handleTunnelControl(ctx context.Context, workerID string, wc *tunnelWorkerConn, payload []byte) {
	msg, err := tunnelclient.DecodeControl(payload)
	if err != nil {
		return
	}
	msgType, _ := msg["type"].(string)
	switch msgType {
	case "open":
		mode, given := msg["input_mode"]
		if !given {
			mode = hub.InputModeOpen
		}
		if mode, _ := mode.(string); mode == hub.InputModeHijack || mode == hub.InputModeOpen {
			mode = s.workerInputMode(ctx, workerID, mode)
			if applied, _ := s.deps.Hub.SetWorkerHello(ctx, workerID, mode, nil); applied {
				_ = s.deps.Hub.BroadcastHijackState(ctx, workerID)
			}
		}
	case "snapshot":
		snapshot, err := buildWorkerFrame(msg, string(payload), s.clock.Wall())
		if err != nil {
			s.logger.Warn("tunnel_bad_snapshot", "worker_id", workerID, "error", err)
			return
		}
		if s.deps.Hub.HasOutputPolicy() {
			delete(snapshot, "ansi_repaint")
		}
		s.showSnapshot(ctx, workerID, wc, snapshot)
	}
}

// tunnelWorkerConn is a tunnel-protocol worker socket (hub.WorkerWS + TunnelSender).
type tunnelWorkerConn struct {
	wsBase
}

// SendInput sends raw terminal bytes as a tunnel data frame (binary).
func (c *tunnelWorkerConn) SendInput(ctx context.Context, data string) error {
	frame := tunnelclient.EncodeFrame(tunnelclient.ChannelData, []byte(data), tunnelclient.FlagData)
	return c.withWrite(ctx, func() error { return c.conn.Write(ctx, websocket.MessageBinary, frame) })
}

// SendHTTPControl sends an inspect control message as a tunnel HTTP frame.
func (c *tunnelWorkerConn) SendHTTPControl(ctx context.Context, msg map[string]any) error {
	payload, err := json.Marshal(msg)
	if err != nil {
		return err
	}
	frame := tunnelclient.EncodeFrame(tunnelclient.ChannelHTTP, payload, tunnelclient.FlagData)
	return c.withWrite(ctx, func() error { return c.conn.Write(ctx, websocket.MessageBinary, frame) })
}

// Close implements hub.WorkerCloser.
func (c *tunnelWorkerConn) Close(_ context.Context, code int, reason string) error {
	return c.conn.Close(websocket.StatusCode(code), reason)
}

// Ensure tunnelWorkerConn satisfies hub.TunnelSender at compile time.
var (
	_ hub.WorkerWS     = (*tunnelWorkerConn)(nil)
	_ hub.TunnelSender = (*tunnelWorkerConn)(nil)
)
