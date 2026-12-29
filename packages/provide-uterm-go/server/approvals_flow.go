//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package server

import (
	"context"
	"errors"
	"unicode/utf8"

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

	if utf8.RuneCountInString(data) > s.deps.Hub.MaxInputChars() {
		s.writeFrame(ctx, bc, frames.MakeErrorFrame("Input too long."))
		return
	}
	generation, allowed := s.deps.Hub.BrowserInputFence(workerID, bc)
	if !allowed {
		return
	}

	// No-op policy gate → forward directly (no interception overhead).
	if s.deps.Hub.IsNoOpPolicyGate() {
		s.forwardInput(ctx, workerID, bc, generation, data)
		return
	}

	verdict, err := s.deps.Hub.JudgeBrowserInput(ctx, workerID, bc, data)
	switch {
	case err != nil:
		s.logger.Debug("intercept_input_failed", "worker_id", workerID, "error", err)
	case verdict.Buffered: // no complete line yet
	case verdict.Allowed():
		s.forwardInput(ctx, workerID, bc, generation, verdict.Command)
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

// forwardInput sends the worker what bc typed, if bc may still type, and writes it
// into the session's events.
func (s *Server) forwardInput(ctx context.Context, workerID string, bc *browserConn, generation uint64, data string) {
	result, _ := s.deps.Hub.SendBrowserOwnedInputAtGeneration(ctx, workerID, bc, generation,
		map[string]any{"type": "input", "data": data, "ts": s.clock.Wall()})
	switch {
	case result.Sent:
		s.deps.Hub.RecordBrowserInput(ctx, workerID, data)
	case result.Reason != hub.OwnedInputNotOwner:
		s.writeFrame(ctx, bc, frames.MakeErrorFrame("Worker connection lost."))
	}
}
