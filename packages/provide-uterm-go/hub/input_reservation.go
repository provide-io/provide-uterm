//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"errors"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
)

const (
	OwnedInputInvalidHijack = "invalid_hijack"
	OwnedInputNoWorker      = "no_worker"
	OwnedInputSendFailed    = "send_failed"
	// A step is for the agent of a worker, and a tunnel has none.
	TunnelNotStepped   = "a tunnel cannot be stepped"
	OwnedInputNotOwner = "not_owner"

	// What a browser typed while its command waited was refused, or is held in turn.
	replayBlocked = "replay_blocked"
	replayPending = "replay_pending"
)

var errOwnedInputUnsupported = errors.New("worker transport does not support this input operation")

// OwnedInputResult describes an exact-owner delivery attempt. LeaseExpiresAt
// is populated for a successful REST-hijack send from the same stored lease.
type OwnedInputResult struct {
	Sent           bool
	Reason         string
	LeaseExpiresAt *float64
}

// OwnedInputBatchResult preserves partial delivery. In particular, an
// approval command that reached the worker remains delivered even if replaying
// subsequently buffered input fails.
type OwnedInputBatchResult struct {
	Delivered int
	Total     int
	Reason    string
}

type ownedInputClaim struct {
	browser           BrowserConn
	browserGeneration *uint64
	restID            string
	source            BrowserConn
}

// SendBrowserOwnedInput atomically reserves the current browser owner and
// worker, delivers msg outside the hub lock, and releases the reservation.
func (h *TermHub) SendBrowserOwnedInput(
	ctx context.Context, workerID string, browser BrowserConn, msg map[string]any,
) (OwnedInputResult, error) {
	opCtx, cancel := boundedOperationContext(ctx)
	defer cancel()
	return h.sendOwnedInput(opCtx, workerID, msg, ownedInputClaim{browser: browser, source: browser})
}

// SendBrowserOwnedInputAtGeneration additionally requires the ownership
// generation captured before a policy await or approval hold.
func (h *TermHub) SendBrowserOwnedInputAtGeneration(
	ctx context.Context, workerID string, browser BrowserConn, generation uint64, msg map[string]any,
) (OwnedInputResult, error) {
	opCtx, cancel := boundedOperationContext(ctx)
	defer cancel()
	return h.sendOwnedInput(opCtx, workerID, msg, ownedInputClaim{
		browser: browser, browserGeneration: &generation, source: browser,
	})
}

// SendApprovedBrowserInputAtGeneration sends the approved command and then what
// the browser typed while it waited. Only the command was approved: the rest goes
// through the policy like any input, and may be held in its turn.
//
// One reservation covers it all, and the browser stays parked until its buffer is
// empty. Fresh input therefore either joins the buffer or waits behind the same
// reservation; it cannot overtake the command or the replay.
func (h *TermHub) SendApprovedBrowserInputAtGeneration(
	ctx context.Context, workerID string, browser BrowserConn, generation uint64, command map[string]any,
) (OwnedInputBatchResult, error) {
	opCtx, cancel := boundedOperationContext(ctx)
	defer cancel()
	batch := OwnedInputBatchResult{Total: 1}
	claim := ownedInputClaim{browser: browser, browserGeneration: &generation, source: browser}
	reservation, result, err := h.reserveOwnedInput(opCtx, workerID, claim)
	if err != nil || reservation == nil {
		h.releaseParkedBrowser(browser)
		batch.Reason = result.Reason
		return batch, err
	}
	send := func(msg map[string]any) error {
		h.Router.RecordKeystroke(browser)
		return h.Router.deliverWorker(opCtx, reservation.Worker, reservation.IsTunnel, msg)
	}
	var held *InputVerdict
	sendErr := send(command)
	if sendErr == nil {
		batch.Delivered++
	}
	for sendErr == nil && held == nil {
		typed := h.takeHeldInput(browser)
		if typed == "" {
			break
		}
		verdict, ok := h.judgeReplay(opCtx, workerID, browser, typed)
		switch {
		case verdict.Buffered: // no complete line yet: it waits for the rest
		case !ok:
			batch.Total++
			batch.Reason = replayBlocked
		case verdict.Allowed():
			batch.Total++
			if sendErr = send(map[string]any{"type": "input", "data": verdict.Command, "ts": h.clock.Wall()}); sendErr == nil {
				batch.Delivered++
				h.RecordBrowserInput(opCtx, workerID, verdict.Command)
			}
		default:
			batch.Total++
			held = &verdict
		}
	}
	finished, err := h.finishOwnedInput(opCtx, workerID, claim, reservation, sendErr)
	switch {
	case held != nil:
		// Parked again only now: telling the browsers may prune a dead one, which
		// waits for the reservation.
		batch.Reason = replayPending
		if id, perr := h.ParkBrowserForApproval(opCtx, workerID, browser, held.Command, held.Decision, generation); id == "" {
			h.logger.Debug("park_for_approval_failed", "worker_id", workerID, "error", perr)
			h.releaseParkedBrowser(browser)
		}
	case sendErr != nil:
		h.releaseParkedBrowser(browser)
	}
	if !finished.Sent {
		batch.Reason = finished.Reason
		return batch, err
	}
	return batch, nil
}

// maxEventKeys is how much of what was typed an event has, in characters.
const maxEventKeys = 120

// EventKeys is what an event has of what was typed: its beginning, without
// secrets.
func EventKeys(typed string) string { return screen.FirstChars(WithoutSecrets(typed), maxEventKeys) }

// RecordBrowserInput has the session's events say that a dashboard typed data.
func (h *TermHub) RecordBrowserInput(ctx context.Context, workerID, data string) {
	_, _ = h.AppendEventData(ctx, workerID, "input_send",
		map[string]any{"owner": "dashboard_ws", "keys": EventKeys(data)})
}

// takeHeldInput takes what a parked browser typed. When that is nothing, the
// browser is released in the same step, so no input can be held for nobody.
func (h *TermHub) takeHeldInput(browser BrowserConn) string {
	h.lock.Lock()
	defer h.lock.Unlock()
	typed := h.holdBuffers[browser]
	delete(h.holdBuffers, browser)
	if typed == "" {
		delete(h.pausedBrowsers, browser)
	}
	return typed
}

// judgeReplay asks the policy about input that was held, telling the browser
// when it is refused, which is ok=false. A policy that fails refuses.
func (h *TermHub) judgeReplay(
	ctx context.Context, workerID string, browser BrowserConn, typed string,
) (verdict InputVerdict, ok bool) {
	if runeLen(typed) > h.maxInputChars {
		tellBrowser(ctx, browser, "Input too long.")
		return InputVerdict{}, false
	}
	verdict, err := h.JudgeBrowserInput(ctx, workerID, browser, typed)
	if err != nil {
		h.logger.Debug("intercept_input_failed", "worker_id", workerID, "error", err)
		return InputVerdict{}, false
	}
	if verdict.Buffered || verdict.Allowed() || verdict.Decision.Action == "hold" {
		return verdict, true
	}
	tellBrowser(ctx, browser, verdict.Refusal())
	return verdict, false
}

// BrowserInputFence captures a browser's current authorization generation.
func (h *TermHub) BrowserInputFence(workerID string, browser BrowserConn) (uint64, bool) {
	h.lock.Lock()
	defer h.lock.Unlock()
	st := h.registry.Get(workerID)
	if st == nil || st.HijackPending != nil {
		return 0, false
	}
	if _, registered := st.Browsers[browser]; !registered || !h.CanSendInput(st, browser) {
		return 0, false
	}
	return st.HijackOwnerGeneration, true
}

// SendRESTOwnedInput atomically reserves the exact REST hijack id and worker,
// delivers msg outside the hub lock, and releases the reservation.
func (h *TermHub) SendRESTOwnedInput(
	ctx context.Context, workerID, hijackID string, msg map[string]any,
) (OwnedInputResult, error) {
	opCtx, cancel := boundedOperationContext(ctx)
	defer cancel()
	return h.sendOwnedInput(opCtx, workerID, msg, ownedInputClaim{restID: hijackID})
}

func (h *TermHub) sendOwnedInput(
	ctx context.Context, workerID string, msg map[string]any, claim ownedInputClaim,
) (OwnedInputResult, error) {
	reservation, result, err := h.reserveOwnedInput(ctx, workerID, claim)
	if err != nil || reservation == nil {
		return result, err
	}
	if claim.source != nil && str(msg["type"]) == "input" {
		h.Router.RecordKeystroke(claim.source)
	}

	sendErr := error(nil)
	if reservation.IsTunnel && !tunnelTakes(msg) {
		sendErr = errOwnedInputUnsupported
	} else {
		sendErr = h.Router.deliverWorker(ctx, reservation.Worker, reservation.IsTunnel, msg)
	}
	return h.finishOwnedInput(ctx, workerID, claim, reservation, sendErr)
}

// tunnelTakes reports whether msg is anything that is sent into a tunnel.
func tunnelTakes(msg map[string]any) bool {
	msgType := str(msg["type"])
	return msgType == "input" || httpInspectControlTypes[msgType]
}

func (h *TermHub) reserveOwnedInput(
	ctx context.Context, workerID string, claim ownedInputClaim,
) (*InputSendReservation, OwnedInputResult, error) {
	for {
		h.lock.Lock()
		st := h.registry.Get(workerID)
		if st == nil {
			h.lock.Unlock()
			return nil, OwnedInputResult{Reason: claim.invalidReason()}, nil
		}
		if pending := st.LifecyclePending; pending != nil {
			done := pending.Done
			h.lock.Unlock()
			if err := waitInputReservation(ctx, done); err != nil {
				return nil, OwnedInputResult{}, err
			}
			continue
		}
		if pending := st.InputSendPending; pending != nil {
			done := pending.Done
			h.lock.Unlock()
			if err := waitInputReservation(ctx, done); err != nil {
				return nil, OwnedInputResult{}, err
			}
			continue
		}
		if !h.claimOwnsInput(st, claim) || st.HijackPending != nil {
			h.lock.Unlock()
			return nil, OwnedInputResult{Reason: claim.invalidReason()}, nil
		}
		if st.WorkerWS == nil {
			h.lock.Unlock()
			return nil, OwnedInputResult{Reason: OwnedInputNoWorker}, nil
		}
		if claim.browser != nil && h.State.IsDashboardHijackActive(st) && st.HijackOwner == claim.browser {
			expires := h.clock.Monotonic() + float64(h.Lease.DashboardHijackLeaseS())
			st.HijackOwnerExpiresAt = &expires
		}
		reservation := &InputSendReservation{
			Worker: st.WorkerWS, WorkerGeneration: st.WorkerGeneration,
			IsTunnel: st.IsTunnelWorker, Done: make(chan struct{}),
		}
		st.InputSendPending = reservation
		h.lock.Unlock()
		return reservation, OwnedInputResult{}, nil
	}
}

func (h *TermHub) claimOwnsInput(st *WorkerTermState, claim ownedInputClaim) bool {
	if claim.restID != "" {
		return st.HijackSession != nil &&
			st.HijackSession.HijackID == claim.restID &&
			st.HijackSession.LeaseExpiresAt > h.clock.Monotonic()
	}
	if claim.browser == nil {
		return false
	}
	if claim.browserGeneration != nil && st.HijackOwnerGeneration != *claim.browserGeneration {
		return false
	}
	if _, registered := st.Browsers[claim.browser]; !registered {
		return false
	}
	return h.CanSendInput(st, claim.browser)
}

func (h *TermHub) finishOwnedInput(
	ctx context.Context,
	workerID string,
	claim ownedInputClaim,
	reservation *InputSendReservation,
	sendErr error,
) (OwnedInputResult, error) {
	result := OwnedInputResult{}
	h.lock.Lock()
	st := h.registry.Get(workerID)
	if st != nil && st.InputSendPending == reservation {
		st.InputSendPending = nil
		unsupported := errors.Is(sendErr, errOwnedInputUnsupported)
		if sendErr == nil && st.WorkerWS == reservation.Worker && st.WorkerGeneration == reservation.WorkerGeneration {
			result.Sent = true
			st.LastActivityAt = h.clock.Monotonic()
			if claim.restID != "" && st.HijackSession != nil && st.HijackSession.HijackID == claim.restID {
				expires := st.HijackSession.LeaseExpiresAt
				result.LeaseExpiresAt = &expires
			}
		} else if sendErr != nil && !unsupported && ctx.Err() == nil && st.WorkerWS == reservation.Worker && st.WorkerGeneration == reservation.WorkerGeneration {
			st.WorkerWS = nil
		}
	}
	close(reservation.Done)
	h.lock.Unlock()
	if result.Sent {
		return result, nil
	}
	if errors.Is(sendErr, errOwnedInputUnsupported) {
		result.Reason = TunnelNotStepped
		return result, nil
	}
	result.Reason = OwnedInputSendFailed
	if ctx.Err() != nil {
		return result, sendErr
	}
	return result, nil
}

func (claim ownedInputClaim) invalidReason() string {
	if claim.restID != "" {
		return OwnedInputInvalidHijack
	}
	return OwnedInputNotOwner
}

func waitInputReservation(ctx context.Context, done <-chan struct{}) error {
	acknowledgeReservationWait(ctx)
	select {
	case <-done:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}
