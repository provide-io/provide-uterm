//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"os"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/deckmux"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverconfig"
)

// deckBroadcaster adapts the hub's browser broadcast to deckmux.Broadcaster so
// presence/control_transfer frames fan out to every browser of a session —
// the Go analogue of the Python DeckMuxPresence(hub) back-reference calling
// hub.broadcast(worker_id, msg).
type deckBroadcaster struct{ h *hub.TermHub }

// Broadcast forwards a DeckMux message to all browsers of workerID via the hub.
func (b deckBroadcaster) Broadcast(workerID string, msg map[string]any) error {
	return b.h.Broadcast(context.Background(), workerID, msg)
}

// deck lazily constructs (once) the per-server DeckMux presence service wired to
// the hub broadcast. Mirrors the app-factory wiring that sets
// hub.deckmux_* attributes on the Python server.
func (s *Server) deck() *deckmux.DeckMuxPresence {
	s.deckOnce.Do(func() {
		s.deckPresence = deckmux.NewDeckMuxPresence(deckBroadcaster{s.deps.Hub})
	})
	return s.deckPresence
}

// deckPrincipalT is the deckmux.Principal (+ optional DisplayNamed) adapter over
// a resolved server principal.
type deckPrincipalT struct {
	subject, display string
	tenant           *string
}

// SubjectID implements deckmux.Principal.
func (p deckPrincipalT) SubjectID() string { return p.subject }

// TenantID implements deckmux.Tenanted.
func (p deckPrincipalT) TenantID() *string { return p.tenant }

// DisplayName implements deckmux.DisplayNamed ("" falls back to the subject id
// inside OnBrowserConnect, matching the Python getattr default).
func (p deckPrincipalT) DisplayName() string { return p.display }

// deckPrincipalFor returns the deckmux principal for a browser connection, or
// nil for an anonymous/unauthenticated browser (the stable per-connection
// anonymous id path). Mirrors the Python ws.state.uterm_principal lookup.
func deckPrincipalFor(bc *browserConn) any {
	p := bc.principal
	if p == nil || p.SubjectID == "" || p.SubjectID == "anonymous" {
		return nil
	}
	display := ""
	if p.DisplayName != nil {
		display = *p.DisplayName
	}
	return deckPrincipalT{subject: p.SubjectID, display: display, tenant: p.TenantID}
}

// deckOnConnect registers a connecting browser with DeckMux and sends it the
// presence_sync frame. Called from the browser handshake BEFORE broadcasts are
// activated, so OnBrowserConnect's fan-out to existing browsers skips this
// (still startup-pending) socket — matching the Python ordering. The sync is
// written through bc.SendText so it serialises with concurrent hub writes.
// deckPrincipal returns the principal for DeckMux identity. Under
// UTERM_TEST_MODE=1 we pass nil so presence uses per-connection AnonIDs
// (multi-tab Playwright expects distinct users even with a shared test admin).
func (s *Server) deckPrincipal(bc *browserConn) any {
	if os.Getenv("UTERM_TEST_MODE") == "1" {
		return nil
	}
	return deckPrincipalFor(bc)
}

// A worker without a definition keeps the historical ad-hoc presence behavior.
func (s *Server) deckOptions(id string) *serverconfig.SessionDefinition {
	if def, ok := s.definition(id); ok {
		return def
	}
	return &serverconfig.SessionDefinition{Presence: true, KeystrokeQueue: "display", AutoTransferIdleS: 30, KeystrokeReplayConfirm: true}
}

func (s *Server) deckOnConnect(ctx context.Context, bc *browserConn, workerID, role string) {
	if bc.onlyWatches {
		return
	}
	def := s.deckOptions(workerID)
	if !def.Presence {
		return
	}
	config := map[string]any{"auto_transfer_idle_s": def.AutoTransferIdleS, "keystroke_queue": def.KeystrokeQueue}
	if _, known := s.definition(workerID); known {
		config["keystroke_replay_confirm"] = def.KeystrokeReplayConfirm
	}
	sync, err := s.deck().ConnectConfigured(workerID, bc, role, s.deckPrincipal(bc), config)
	user, _ := sync["your_id"].(string)
	s.joinDeck(workerID, bc, user, def)
	if err != nil {
		s.logger.Debug("deckmux_connect_failed", "worker_id", workerID, "error", err)
	}
	payload, e := encodeControlMap(sync)
	if e != nil {
		return
	}
	_ = bc.SendText(ctx, payload)
}

// deckHandle routes a presence_update / queued_input / control_request browser
// message through DeckMux. Whoever only watches is not one of those present. Port
// of the deckmux_handle_message dispatch branch in dispatch_browser_event.
func (s *Server) deckHandle(workerID string, bc *browserConn, msg map[string]any) {
	if bc.onlyWatches {
		return
	}
	def := s.deckOptions(workerID)
	if !def.Presence {
		return
	}
	s.deckTurn(workerID, bc, msg)
	if msg["type"] != deckmux.MsgPresenceUpdate {
		return
	}
	if err := s.deck().HandleMessage(workerID, bc, msg, s.deckPrincipal(bc)); err != nil {
		s.logger.Debug("deckmux_handle_failed", "worker_id", workerID, "error", err)
	}
}

// deckOnDisconnect removes a disconnecting browser from DeckMux (broadcasting a
// presence_leave with the last one of its user). Port of the deckmux_on_browser_disconnect finally branch.
func (s *Server) deckOnDisconnect(workerID string, bc *browserConn) {
	s.leaveDeck(workerID, bc)
	if err := s.deck().OnBrowserDisconnect(workerID, bc); err != nil {
		s.logger.Debug("deckmux_disconnect_failed", "worker_id", workerID, "error", err)
	}
}
