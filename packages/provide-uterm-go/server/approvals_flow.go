//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
)

const approvalIDCollision = "Approval request ID collision."

// browserInputGated processes a browser input frame with the input-approval
// pipeline. Port of browser_handlers._handle_input:
//
//   - a parked browser (awaiting an approval decision) has its keystrokes
//     buffered, not forwarded;
//   - the no-op policy gate forwards directly (fast path);
//   - otherwise the line typed so far is kept until it is complete, and each
//     command of it judged: "hold" registers a pending approval for the line and
//     parks the browser (broadcasting approval_pending); "deny" replies with an
//     error; "allow" forwards the line to the worker.
//
// The lease/permission gate (prepare_browser_input) runs first: a non-owner or
// expired-lease browser has its input dropped before any policy work.
func (s *Server) browserInputGated(ctx context.Context, workerID string, bc *browserConn, msg map[string]any) {
	data := stringField(msg, "data")
	if data == "" {
		return
	}

	// The parked check and buffer append are one hub transition. If approval
	// concurrently unparked this browser, continue into normal fenced delivery.
	if held, tooLong := s.deps.Hub.TryHoldBrowserInput(bc, data); held {
		if tooLong {
			s.writeFrame(ctx, bc, frames.MakeErrorFrame("Input too long."))
		}
		return
	}

	if len(data) > s.deps.Hub.MaxInputChars() {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame("Input too long."))
		return
	}
	generation, allowed := s.deps.Hub.BrowserInputFence(workerID, bc)
	if !allowed {
		return
	}

	// No-op policy gate → forward directly (no interception overhead).
	if s.deps.Hub.IsNoOpPolicyGate() {
		_, _ = s.deps.Hub.SendBrowserOwnedInputAtGeneration(ctx, workerID, bc, generation,
			map[string]any{"type": "input", "data": data, "ts": s.clock.Wall()})
		return
	}

	verdict, err := s.deps.Hub.JudgeBrowserInput(ctx, workerID, bc, data)
	switch {
	case err != nil:
		s.logger.Debug("intercept_input_failed", "worker_id", workerID, "error", err)
	case verdict.Buffered: // no complete line yet
	case verdict.Allowed():
		_, _ = s.deps.Hub.SendBrowserOwnedInputAtGeneration(ctx, workerID, bc, generation,
			map[string]any{"type": "input", "data": verdict.Command, "ts": s.clock.Wall()})
	case verdict.Decision.Action == "hold":
		_, perr := s.deps.Hub.ParkBrowserForApproval(ctx, workerID, bc, verdict.Command, verdict.Decision, generation)
		if errors.Is(perr, hub.ErrApprovalDuplicateID) {
			s.writeFrame(ctx, bc, frames.MakeErrorFrame(approvalIDCollision))
		}
		if perr != nil {
			s.logger.Debug("park_for_approval_failed", "worker_id", workerID, "error", perr)
		}
	default: // "deny"
		s.writeFrame(ctx, bc, frames.MakeErrorFrame(verdict.Refusal()))
	}
}

// sendBrowserInput forwards keystrokes to the worker, recording the keystroke as
// this browser's input.
//
// The lease/permission gate runs here, at the worker-forward point: a non-owner
// or expired-lease browser (touch-if-owner lease check + can-send permission
// fails) has its keystroke dropped and never reaches the worker. Port of
// prepare_browser_input applied "before forwarding a browser input to the
// worker" — it also refreshes the dashboard lease when this browser owns it.
//
// Deviation from the Python _handle_input, which runs prepare_browser_input
// before the policy gate (so a denied browser cannot even trigger an approval
// hold): gating at the forward point keeps the approval-hold pipeline intact
// (a held command is a policy decision, not a direct worker forward) while still
// dropping every ungated/approved keystroke a non-owner would push to the worker.
func (s *Server) sendBrowserInput(ctx context.Context, workerID string, bc *browserConn, data string) {
	_, _ = s.deps.Hub.SendBrowserOwnedInput(ctx, workerID, bc,
		map[string]any{"type": "input", "data": data, "ts": s.clock.Wall()})
}
