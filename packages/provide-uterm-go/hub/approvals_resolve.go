//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"cmp"
	"context"
	"errors"
	"slices"
	"strings"
)

// ErrApprovalOwnershipInvalid means the submitting browser's capability fence
// no longer authorizes worker input.
var ErrApprovalOwnershipInvalid = errors.New("approval input ownership is no longer valid")
var ErrApprovalDuplicateID = errors.New("approval request id already exists")

// PendingApprovals returns a snapshot slice of every request still PENDING, in the
// order they came in.
// The store lock is held only for the snapshot; callers iterate the returned
// copy. Port of the “hub.approval_store._requests.values()“ iteration the
// Python “GET /api/approvals“ route performs (which this exposes as a proper
// accessor rather than reaching the private dict).
func (s *InMemoryApprovalStore) PendingApprovals() []*ApprovalRequest {
	s.mu.Lock()
	defer s.mu.Unlock()
	var out []*ApprovalRequest
	for _, req := range s.requests {
		if req.Status == ApprovalPending {
			out = append(out, cloneApprovalRequest(req))
		}
	}
	slices.SortFunc(out, func(a, b *ApprovalRequest) int { return cmp.Compare(a.Revision, b.Revision) })
	return out
}

// IsNoOpPolicyGate reports whether the hub's input policy gate is the default
// allow-everything gate. Port of browser_handlers._is_noop_policy_gate: when
// true the browser input path forwards directly without approval interception.
func (h *TermHub) IsNoOpPolicyGate() bool {
	_, ok := h.policyGate.(NoOpPolicyGate)
	return ok
}

// PolicyGate is the gate that judges input.
func (h *TermHub) PolicyGate() PolicyGate { return h.policyGate }

// IsBrowserParked reports whether ws is currently held awaiting an approval
// decision (Python “ws in hub._paused_browsers“).
func (h *TermHub) IsBrowserParked(ws BrowserConn) bool {
	h.lock.Lock()
	defer h.lock.Unlock()
	return h.pausedBrowsers[ws]
}

// HoldBrowserInput appends data to ws's hold buffer while it is parked,
// returning tooLong when the buffer would exceed MaxBufferChars (in which case
// nothing is stored). Port of the “ws in hub._paused_browsers“ branch of
// _handle_input.
func (h *TermHub) HoldBrowserInput(ws BrowserConn, data string) (tooLong bool) {
	h.lock.Lock()
	defer h.lock.Unlock()
	newHold := h.holdBuffers[ws] + data
	if runeLen(newHold) > h.maxBufferChars {
		return true
	}
	h.holdBuffers[ws] = newHold
	return false
}

// TryHoldBrowserInput atomically checks whether ws is still parked and, when
// it is, appends data to the hold buffer. held=false tells the caller that an
// approval concurrently unparked the browser and normal fenced delivery must
// continue instead of dropping the input.
func (h *TermHub) TryHoldBrowserInput(ws BrowserConn, data string) (held, tooLong bool) {
	h.lock.Lock()
	defer h.lock.Unlock()
	if !h.pausedBrowsers[ws] {
		return false, false
	}
	newHold := h.holdBuffers[ws] + data
	if runeLen(newHold) > h.maxBufferChars {
		return true, true
	}
	h.holdBuffers[ws] = newHold
	return true, false
}

// ParkBrowserForApproval registers a pending approval for command, parks ws
// (further input is buffered by HoldBrowserInput until the decision), and
// tells every browser of workerID that it waits. Returns
// the request id. Port of the “decision.action == "hold"“ branch of
// _handle_input.
func (h *TermHub) ParkBrowserForApproval(
	ctx context.Context, workerID string, ws BrowserConn, command string, decision PolicyDecision,
	ownershipGeneration ...uint64,
) (string, error) {
	request := h.newApprovalRequest(workerID, command, decision)
	request.SubmitterID = "anonymous"
	if pr := browserPrincipal(ws); pr != nil {
		request.SubmitterID, request.SubmitterTenantID = pr.SubjectID, pr.TenantID
	}
	h.lock.Lock()
	st := h.registry.Get(workerID)
	generation := uint64(0)
	if st != nil {
		generation = st.HijackOwnerGeneration
	}
	if len(ownershipGeneration) != 0 {
		generation = ownershipGeneration[0]
	}
	if st == nil || st.HijackOwnerGeneration != generation || !h.CanSendInput(st, ws) {
		h.lock.Unlock()
		return "", ErrApprovalOwnershipInvalid
	}
	request.OriginBrowser, request.OriginGeneration = ws, generation
	if !h.Approvals.Add(request) {
		h.lock.Unlock()
		return "", ErrApprovalDuplicateID
	}
	h.pausedBrowsers[ws] = true
	h.lock.Unlock()
	return request.ID, h.announceHold(ctx, request)
}

// ResolveApproval resolves a pending approval exactly once. It claims the
// request (idempotent — a second call is a no-op returning false), then:
//   - on approve, re-injects the held command to the worker as an
//     {"type":"input","data":command,"ts":now} frame;
//   - on reject, broadcasts a red "[REJECTED] Command '…' blocked by Admin."
//     terminal message to the browsers;
//
// then releases the parked browser (on approve, what it typed meanwhile goes
// through the policy first) and broadcasts an approval_resolved frame. Port of
// core_orchestration.resolve_approval (the non-fanout browser/hold path).
//
// resolver is the principal that made the decision; it is used only for the
// audit log line (the self-approval gate lives in the REST route, mirroring
// the Python approve_command handler). reason, when non-nil, is appended to the
// rejection message.
func (h *TermHub) ResolveApproval(
	ctx context.Context, requestID string, approve bool, reason *string, resolver *Principal,
) (bool, error) {
	req := h.Approvals.Get(requestID)
	if req == nil {
		return false, nil
	}
	workerID := req.WorkerID
	command := req.Command

	status := ApprovalRejected
	if approve {
		status = ApprovalApproved
	}
	if !h.Approvals.ClaimRevision(requestID, req.Revision, status) {
		// Already resolved by a concurrent/prior call: idempotent no-op. Or its
		// time was up, which nobody has been told yet.
		h.Approvals.NotifyExpired()
		return false, nil
	}
	if !approve {
		h.releaseWaiting(req)
	}
	detail := ""
	if approve {
		batch, err := h.sendApproved(ctx, req)
		if batch.Delivered == 0 {
			if !h.Approvals.SetStatusRevision(requestID, req.Revision, ApprovalRefused) {
				return true, nil
			}
			_ = h.announceOutcome(ctx, req, "refused", batch.refusal())
			h.logger.Info("approval_resolved",
				"request_id", requestID, "worker_id", workerID,
				"approved", false, "outcome", "refused", "resolver", resolverSubject(resolver))
			if err != nil {
				return true, err
			}
			return true, ErrApprovalOwnershipInvalid
		}
		if batch.Delivered < batch.Total {
			detail = batch.shortfall()
			h.logger.Info("approval_replay_failed",
				"request_id", requestID, "worker_id", workerID,
				"delivered", batch.Delivered, "total", batch.Total, "reason", batch.Reason)
		}
	} else if err := h.Router.broadcastToThePeople(ctx, workerID, map[string]any{
		"type": "term", "data": rejectMessage(WithoutSecrets(strings.TrimSpace(command)), reason),
	}); err != nil {
		return true, err
	}

	// Re-check the opaque record identity before publishing/auditing a terminal
	// outcome. A long-running resolver may outlive pruning and ID reuse.
	if !h.Approvals.SetStatusRevision(requestID, req.Revision, status) {
		return true, nil
	}

	outcome := "rejected"
	if approve {
		outcome = "approved"
	}
	if err := h.announceOutcome(ctx, req, outcome, detail); err != nil {
		return true, err
	}
	h.logger.Info("approval_resolved",
		"request_id", requestID, "worker_id", workerID,
		"approved", approve, "outcome", outcome, "resolver", resolverSubject(resolver))
	return true, nil
}

// settleExpiredApproval releases the browser that waited for a request nobody
// answered in time, dropping what it typed meanwhile, and tells every browser of
// the worker. Port of core_orchestration.handle_expired_approval.
func (h *TermHub) settleExpiredApproval(req *ApprovalRequest) {
	ctx := context.Background() // a sweep's work, on nobody's behalf; every send has its own deadline
	if req.IsFanout {
		h.AnnounceFanoutOutcome(ctx, req, "timeout", "expired")
		return
	}
	h.releaseWaiting(req)
	_ = h.announceOutcome(ctx, req, "timeout", "expired")
}

// refusal is why nothing of the batch was delivered, and shortfall why not all of
// it. The words are those of core_orchestration.resolve_approval.
func (b OwnedInputBatchResult) refusal() string {
	if b.Reason == OwnedInputNoWorker || b.Reason == OwnedInputSendFailed {
		return "no_worker"
	}
	return "invalid_owner"
}

func (b OwnedInputBatchResult) shortfall() string {
	if b.Reason == replayPending || b.Reason == replayBlocked {
		return b.Reason
	}
	return "replay_failed"
}

// sendApproved delivers an approved command to whom it was held for: under the
// REST lease it came from, or for the browser that typed it.
func (h *TermHub) sendApproved(ctx context.Context, req *ApprovalRequest) (OwnedInputBatchResult, error) {
	command := map[string]any{"type": "input", "data": req.Command, "ts": h.clock.Wall()}
	if req.RESTHijackID == "" {
		return h.SendApprovedBrowserInputAtGeneration(ctx, req.WorkerID, req.OriginBrowser, req.OriginGeneration, command)
	}
	defer h.releaseRESTInput(req)
	result, err := h.SendRESTOwnedInput(ctx, req.WorkerID, req.RESTHijackID, command)
	batch := OwnedInputBatchResult{Total: 1, Reason: result.Reason}
	if result.Sent {
		batch.Delivered = 1
	}
	return batch, err
}

// releaseWaiting lets whoever waited for req, a browser or a REST lease, type
// again.
func (h *TermHub) releaseWaiting(req *ApprovalRequest) {
	h.releaseParkedBrowser(req.OriginBrowser)
	h.releaseRESTInput(req)
}

// releaseParkedBrowser lets ws type again and drops what it typed while it
// waited.
func (h *TermHub) releaseParkedBrowser(ws BrowserConn) {
	h.lock.Lock()
	defer h.lock.Unlock()
	delete(h.pausedBrowsers, ws)
	delete(h.holdBuffers, ws)
}

// rejectMessage builds the red terminal rejection banner. Byte-identical to the
// Python resolve_approval deny branch (with an optional yellow reason clause).
func rejectMessage(command string, reason *string) string {
	msg := "\r\x1b[31m[REJECTED] Command '" + command + "' blocked by Admin.\x1b[0m"
	if reason != nil && *reason != "" {
		msg += " \x1b[33mReason: " + *reason + "\x1b[0m"
	}
	return msg + "\r"
}

// resolverSubject returns the resolver's subject id for the audit log, or
// "unknown" when no resolver was supplied.
func resolverSubject(resolver *Principal) string {
	if resolver == nil {
		return "unknown"
	}
	return resolver.SubjectID
}
