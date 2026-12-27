//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"sync/atomic"
	"time"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/boundedjson"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/controlchannel"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/egress"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/pty"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/tunnelclient"
)

// The bridge from a PAM login's session to a tunnel. Port of
// provide.uterm.server.pam_tunnel.
//
// The terminal is taken from the hub, as a browser would take it: whoever read the
// program or its capture socket here would take the output away from the session. So the
// bridge is one more browser of the session. A relay that reads slowly is behind an
// outbox of its own, and nobody here waits for it.

const (
	// The size that the terminal over there opens with.
	pamTunnelCols, pamTunnelRows = 80, 24
	// clearTerminal clears a terminal, before a screen is drawn on it anew.
	clearTerminal = "\x1b[H\x1b[2J"
)

// tunnelConn is the tunnel-client surface the bridge drives. *tunnelclient.Client
// satisfies it; tests supply an in-memory fake so no live WebSocket is needed.
type tunnelConn interface {
	Connect(ctx context.Context) error
	OpenTerminal(ctx context.Context, cols, rows int) error
	SendData(ctx context.Context, data []byte, channel byte) error
	Recv(ctx context.Context) (tunnelclient.Frame, error)
	Close() error
}

// PamTunnelBridge joins the terminal of a session to a tunnel. Port of PamTunnelBridge.
type PamTunnelBridge struct {
	hub       *hub.TermHub
	sessionID string
	// writable is whether what is typed over there reaches the session.
	writable bool
	tunnel   tunnelConn
	logger   loggerLike

	outbox *browserOutbox // nil until the session has it
	frames *controlchannel.Decoder
	typing chan struct{} // closed when the bridge has left
	// hasOutput is whether the session tells its output, and not only its screen: a pty
	// one does not. Only the outbox's writer uses it, as frames.
	hasOutput bool
	// behind is whether the next screen is to be drawn even so: there was output before
	// the bridge came, or some was dropped.
	behind atomic.Bool
}

// NewPamTunnelBridge is a bridge from a session to tunnel, which nothing passes before
// Start.
func NewPamTunnelBridge(h *hub.TermHub, sessionID string, writable bool, tunnel tunnelConn, logger loggerLike) *PamTunnelBridge {
	return &PamTunnelBridge{
		hub: h, sessionID: sessionID, writable: writable, tunnel: tunnel, logger: privatePamLogger(logger),
		frames: controlchannel.NewDecoder(controlchannel.DecoderOptions{MaxControlPayloadBytes: h.MaxWSMessageBytes()}),
		typing: make(chan struct{}),
	}
}

// Start joins the two. A bridge that fails to start has left nothing behind. ctx is only
// for the start.
func (b *PamTunnelBridge) Start(ctx context.Context) error {
	if err := b.join(ctx); err != nil {
		b.leave()
		return err
	}
	go b.typed()
	b.logger.Info("pam_tunnel_started", "session_id", b.sessionID)
	return nil
}

func (b *PamTunnelBridge) join(ctx context.Context) error {
	if err := b.tunnel.Connect(ctx); err != nil {
		return err
	}
	if err := b.tunnel.OpenTerminal(ctx, pamTunnelCols, pamTunnelRows); err != nil {
		return err
	}
	b.outbox = newBrowserOutbox(outboxPeer{
		write: b.show,
		close: func(int, string) { _ = b.tunnel.Close() },
		// The last one may be older than what was dropped, so a new one is asked for.
		lastScreen:   func(context.Context) (string, error) { return "", nil },
		askForScreen: b.askForScreen,
	}, newSessionPace(), b.hub.WSIdleTimeout())
	state, err := b.hub.RegisterBrowser(ctx, b.sessionID, b, "admin", false)
	if err != nil {
		return err
	}
	// Nobody comes back with it: another tunnel is another one.
	if token := stringField(state, "resume_token"); token != "" {
		if err := b.hub.ResumeStore().Revoke(ctx, token); err != nil {
			return err
		}
	}
	// A worker that is still to come tells its screen by itself.
	b.askForScreen(ctx)
	return nil
}

// Stop ends it, and returns once it has given back what it held.
func (b *PamTunnelBridge) Stop() {
	_ = b.tunnel.Close() // which ends the typing
	<-b.typing
}

func (b *PamTunnelBridge) leave() {
	defer close(b.typing)
	_ = b.tunnel.Close()
	if b.outbox == nil {
		return
	}
	b.outbox.stop()
	ctx := context.Background()
	_, _ = b.hub.CleanupBrowserDisconnect(ctx, b.sessionID, b, false)
	_ = b.hub.PruneIfIdle(ctx, b.sessionID)
}

// SendText implements hub.BrowserSender.
func (b *PamTunnelBridge) SendText(_ context.Context, payload string) error {
	return b.outbox.send(payload)
}

// Close implements hub.BrowserCloser.
func (b *PamTunnelBridge) Close(context.Context, int, string) error {
	b.outbox.lastWords()
	return b.tunnel.Close()
}

// UtermPrincipal is whom the hub takes the relay for.
func (b *PamTunnelBridge) UtermPrincipal() any {
	return &hub.Principal{SubjectID: "pam-relay:" + b.sessionID, Roles: map[string]bool{"admin": true}}
}

// show passes on what the hub sends to a browser, if it is for a terminal.
func (b *PamTunnelBridge) show(ctx context.Context, payload string) error {
	chunks, err := b.frames.Feed(payload)
	if err != nil {
		return err
	}
	for _, chunk := range chunks {
		text := ""
		switch chunk := chunk.(type) {
		case controlchannel.DataChunk:
			b.hasOutput = true
			text = chunk.Data
		case controlchannel.ControlChunk:
			text = b.screenOf(chunk.Control)
		}
		if text == "" {
			continue
		}
		if err := b.tunnel.SendData(ctx, []byte(text), tunnelclient.ChannelData); err != nil {
			return err
		}
	}
	return nil
}

// screenOf is what draws the screen in frame, unless its output has. All other frames are
// for browsers.
func (b *PamTunnelBridge) screenOf(frame map[string]any) string {
	if frame["type"] != frames.TypeSnapshot || (b.hasOutput && !b.behind.Load()) {
		return ""
	}
	b.behind.Store(false)
	return clearTerminal + strings.ReplaceAll(stringField(frame, "screen"), "\n", "\r\n")
}

func (b *PamTunnelBridge) askForScreen(ctx context.Context) {
	b.behind.Store(true)
	_ = b.hub.RequestScreenFor(ctx, b.sessionID, b)
}

// typed passes on what is typed over there, until the tunnel ends.
func (b *PamTunnelBridge) typed() {
	defer b.leave()
	ctx := context.Background()
	var typing screen.UTF8Decoder
	for {
		frame, err := b.tunnel.Recv(ctx)
		if err != nil || frame.IsEOF() {
			b.logger.Info("pam_tunnel_ended", "session_id", b.sessionID)
			return
		}
		if frame.Channel != tunnelclient.ChannelData || !b.writable {
			continue
		}
		if data := typing.Decode(frame.Payload); data != "" {
			_, _ = b.hub.SendWorker(ctx, b.sessionID, map[string]any{
				"type": frames.TypeInput, "data": data, "ts": float64(time.Now().UnixNano()) / 1e9,
			})
		}
	}
}

// ── relay tunnel provisioning + bridge wiring ───────────────────────────────

// createRelayTunnel POSTs /api/tunnels and parses (worker_token, ws_endpoint).
// Logs and returns an error on any failure (the
// caller swallows it) — the Go analogue of Python's `except: return None`. Port
// of _create_relay_tunnel.
func (p *PamIntegration) createRelayTunnel(ctx context.Context, sessionID, displayName string) (string, string, error) {
	url := strings.TrimRight(*p.cfg.RelayURL, "/") + "/api/tunnels"
	// Three strings: json.Marshal cannot fail.
	body, _ := json.Marshal(map[string]any{
		"session_id":   sessionID,
		"display_name": displayName,
		"tunnel_type":  "terminal",
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, url, bytes.NewReader(body))
	if err != nil {
		p.logger.Warn("create_relay_tunnel_failed", "url", egress.DisplayURL(url), "error", egress.ErrorText(err))
		return "", "", err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Authorization", "Bearer "+*p.cfg.RelayToken)
	answer, err := p.client.Exchange(req)
	if err != nil {
		p.logger.Warn("create_relay_tunnel_failed", "url", egress.DisplayURL(url), "error", egress.ErrorText(err))
		return "", "", err
	}
	if answer.Status >= http.StatusBadRequest {
		err := fmt.Errorf("relay tunnel provisioning returned status %d", answer.Status)
		p.logger.Warn("create_relay_tunnel_failed", "url", egress.DisplayURL(url), "error", egress.ErrorText(err))
		return "", "", err
	}
	var parsed struct {
		WorkerToken string `json:"worker_token"`
		WSEndpoint  string `json:"ws_endpoint"`
	}
	if err := boundedjson.Unmarshal(answer.Body, &parsed); err != nil {
		p.logger.Warn("create_relay_tunnel_failed", "url", egress.DisplayURL(url), "error", egress.ErrorText(err))
		return "", "", err
	}
	return parsed.WorkerToken, parsed.WSEndpoint, nil
}

// provisionTunnel shows the terminal of a login's session on the relay. Best effort: what
// fails is logged. Port of the relay-tunnel tail of _on_open.
func (p *PamIntegration) provisionTunnel(ctx context.Context, ev pty.PamEvent, sessionID string) {
	displayName := ev.Username + " (" + ttyOrPam(ev.TTY) + ")"
	workerToken, wsEndpoint, err := p.createRelayTunnel(ctx, sessionID, displayName)
	if err != nil {
		return // already logged
	}
	bridge := NewPamTunnelBridge(p.hub, sessionID, !p.isCaptured(ev), p.newTunnel(wsEndpoint, workerToken), p.logger)
	if err := bridge.Start(ctx); err != nil {
		p.logger.Warn("pam_tunnel_start_failed", "session_id", sessionID, "error", egress.ErrorText(err))
		return
	}
	if !p.keepBridge(ev, sessionID, bridge) {
		bridge.Stop()
	}
}

// keepBridge has the end of ev's login stop bridge, or says that it is too late: the login
// ended while the tunnel was made, or this server does.
func (p *PamIntegration) keepBridge(ev pty.PamEvent, sessionID string, bridge *PamTunnelBridge) bool {
	p.bridgesMu.Lock()
	defer p.bridgesMu.Unlock()
	if p.bridges == nil || p.loginOf(ev) != sessionID {
		return false
	}
	p.bridges[sessionID] = bridge
	return true
}

// stopBridge stops and removes the bridge for a session, if one exists. Port of
// the bridge-pop-and-stop head of _on_close.
func (p *PamIntegration) stopBridge(sessionID string) {
	p.bridgesMu.Lock()
	bridge := p.bridges[sessionID]
	delete(p.bridges, sessionID)
	p.bridgesMu.Unlock()
	if bridge != nil {
		bridge.Stop()
	}
}

// stopBridges stops them all, for good.
func (p *PamIntegration) stopBridges() {
	p.bridgesMu.Lock()
	bridges := p.bridges
	p.bridges = nil
	p.bridgesMu.Unlock()
	for _, bridge := range bridges {
		bridge.Stop()
	}
}
