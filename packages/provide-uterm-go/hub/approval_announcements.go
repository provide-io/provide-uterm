//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"slices"
)

// Telling those who can decide about a held command that it waits. Port of
// provide.uterm.server.bridge.hub.approval_announcements.
//
// They read all of it. Whoever else is shown a held command reads it without its
// secrets: it was typed at somebody else's keyboard, and no terminal showed it.
//
// A held fan-out belongs to a group, which has neither browsers nor events of its
// own. It is announced in the sessions it would type in: in their events, and to
// those connected to them who can decide about it. Nobody else there waits for it.

// builtInRedactor takes out what the built-in rules know for a secret. Nothing
// changes it once it is built.
var builtInRedactor = NewStreamRedactor(DefaultRules())

// WithoutSecrets is text as somebody may read it who is not to know the secrets
// in it. To be asked for the whole text, before any cut: a cut could leave part of
// a secret that no rule knows.
func WithoutSecrets(text string) string { return builtInRedactor.Redact(text) }

func approvalPendingFrame(request *ApprovalRequest, command string) map[string]any {
	return map[string]any{
		"type":       "approval_pending",
		"command":    command,
		"request_id": request.ID,
		"expires_at": request.ExpiresAt,
	}
}

// emptyNil is text, or nil when there is none.
func emptyNil(text string) any {
	if text == "" {
		return nil
	}
	return text
}

func (h *TermHub) mayDecide(ws BrowserConn, role string, request *ApprovalRequest) bool {
	return role == "admin" && h.MayDecide != nil && h.MayDecide(ws, request)
}

// tellOfApproval sends the browsers of workerID one of two frames, by whether they
// can decide about request; nil is none. Whoever only watches hears of neither.
func (h *TermHub) tellOfApproval(
	ctx context.Context, workerID string, request *ApprovalRequest, deciders, others map[string]any,
) error {
	toDeciders, err := encodeBrowserFrame(deciders)
	if err != nil {
		return err
	}
	toOthers := ""
	if others != nil {
		toOthers, _ = encodeBrowserFrame(others) // as good as the other one
	}
	var told []browserRole
	payloads := map[BrowserConn]string{}
	for _, browser := range h.startedBrowsers(workerID) {
		payload := toOthers
		if h.mayDecide(browser.ws, browser.role, request) {
			payload = toDeciders
		}
		if payload != "" && !OnlyWatches(browser.ws) {
			payloads[browser.ws] = payload
			told = append(told, browser)
		}
	}
	return h.Router.sendEach(ctx, workerID, told, func(browser browserRole) string { return payloads[browser.ws] })
}

// startedBrowsers are the browsers of workerID that have gone through their
// startup window. The others are shown what waits when they have.
func (h *TermHub) startedBrowsers(workerID string) []browserRole {
	h.lock.Lock()
	defer h.lock.Unlock()
	st := h.registry.Get(workerID)
	if st == nil {
		return nil
	}
	var browsers []browserRole
	for ws, role := range st.Browsers {
		if !h.startupPendingBrowsers[ws] {
			browsers = append(browsers, browserRole{ws, role})
		}
	}
	return browsers
}

// announceHold tells everybody in the session of request that it waits.
func (h *TermHub) announceHold(ctx context.Context, request *ApprovalRequest) error {
	return h.tellOfApproval(ctx, request.WorkerID, request,
		approvalPendingFrame(request, request.Command),
		approvalPendingFrame(request, WithoutSecrets(request.Command)))
}

// AnnounceFanoutHold tells those who can decide, in each session of request, that
// it waits.
func (h *TermHub) AnnounceFanoutHold(ctx context.Context, request *ApprovalRequest) {
	ctx = context.WithoutCancel(ctx) // whoever sent it need not stay for that
	for _, workerID := range request.WorkerIDs {
		_ = h.tellOfApproval(ctx, workerID, request, approvalPendingFrame(request, request.Command), nil)
	}
}

// AnnounceFanoutOutcome tells each session of request what became of it. No detail
// is "".
func (h *TermHub) AnnounceFanoutOutcome(ctx context.Context, request *ApprovalRequest, outcome, detail string) {
	ctx = context.WithoutCancel(ctx)
	for _, workerID := range request.WorkerIDs {
		_ = h.tellOfApproval(ctx, workerID, request, outcomeFrame(request, outcome, detail), nil)
		h.keepOutcome(ctx, workerID, request, outcome, detail)
	}
}

// announceOutcome tells everybody in the session of request what became of it.
func (h *TermHub) announceOutcome(ctx context.Context, request *ApprovalRequest, outcome, detail string) error {
	h.keepOutcome(ctx, request.WorkerID, request, outcome, detail)
	return h.Router.broadcastToThePeople(ctx, request.WorkerID, outcomeFrame(request, outcome, detail))
}

func outcomeFrame(request *ApprovalRequest, outcome, detail string) map[string]any {
	return map[string]any{
		"type": "approval_resolved", "request_id": request.ID, "outcome": outcome, "detail": emptyNil(detail),
	}
}

func (h *TermHub) keepOutcome(ctx context.Context, workerID string, request *ApprovalRequest, outcome, detail string) {
	_, _ = h.AppendEventData(ctx, workerID, "approval_resolved",
		map[string]any{"request_id": request.ID, "outcome": outcome, "detail": emptyNil(detail)})
}

// ShowPendingApprovals shows ws, which just connected to workerID as role, what
// waits there and it can decide.
func (h *TermHub) ShowPendingApprovals(ctx context.Context, workerID string, ws BrowserConn, role string) {
	waiting := slices.DeleteFunc(h.Approvals.PendingApprovals(), func(request *ApprovalRequest) bool {
		return request.WorkerID != workerID && !slices.Contains(request.WorkerIDs, workerID)
	})
	for _, listed := range waiting {
		if !h.mayDecide(ws, role, listed) {
			continue
		}
		// It may have been decided while the one before it was sent, and ws was told
		// so then.
		request := h.Approvals.Get(listed.ID)
		if request == nil || request.Status != ApprovalPending {
			continue
		}
		if payload, err := encodeBrowserFrame(approvalPendingFrame(request, request.Command)); err == nil {
			_ = sendToBrowser(ctx, ws, payload)
		}
	}
}
