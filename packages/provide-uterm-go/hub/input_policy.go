//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package hub

import (
	"context"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/frames"
)

// lineEnds are what ends a command line.
const lineEnds = "\r\n"

// SplitCommand splits a shell command chain at ;, &&, || and | outside quotes
// and escapes, each command trimmed and none empty. Port of
// semantics.CommandSplitter.
func SplitCommand(command string) []string {
	var parts []string
	keep := func(part string) {
		if part = strings.TrimSpace(part); part != "" {
			parts = append(parts, part)
		}
	}
	var quote byte // the quote we are in, or 0
	start := 0
	for i := 0; i < len(command); i++ {
		switch c := command[i]; {
		case c == '\\' && quote != '\'':
			i++ // what is escaped is no operator and no quote
		case quote != 0:
			if c == quote {
				quote = 0
			}
		case c == '\'' || c == '"':
			quote = c
		case c == ';' || c == '|' || strings.HasPrefix(command[i:], "&&"):
			keep(command[start:i])
			if c != ';' && strings.HasPrefix(command[i+1:], command[i:i+1]) {
				i++ // && and ||
			}
			start = i + 1
		}
	}
	keep(command[min(start, len(command)):])
	return parts
}

// InputVerdict is what the input policy says about something typed. Port of the
// outcomes of browser_handlers._handle_input and rest_input.admit_rest_input.
type InputVerdict struct {
	// Decision is the policy's. Its action is "allow" for input to be typed.
	Decision PolicyDecision
	// Command is the line to type, or to hold: all of it, with what was typed
	// before the line was complete.
	Command string
	// Part is what of the command the policy did not allow.
	Part string
	// Buffered input is no complete line yet, and is kept until it is.
	Buffered bool
}

// Allowed reports whether Command may be typed.
func (v InputVerdict) Allowed() bool { return !v.Buffered && v.Decision.Action == "allow" }

// Refusal is what whoever typed refused input is told.
func (v InputVerdict) Refusal() string { return "Command part blocked by policy: " + v.Part }

// judge asks the policy about each of parts, up to one it does not allow.
func (h *TermHub) judge(ctx context.Context, pc PolicyContext, command string, parts ...string) (InputVerdict, error) {
	verdict := InputVerdict{Command: command}
	for _, verdict.Part = range parts {
		var err error
		verdict.Decision, err = h.policyGate.InterceptInput(ctx, verdict.Part, pc)
		if err != nil || !verdict.Allowed() {
			return verdict, err
		}
	}
	return verdict, nil
}

// judgeLine asks the policy about each command of a complete line.
func (h *TermHub) judgeLine(ctx context.Context, pc PolicyContext, line string) (InputVerdict, error) {
	parts := SplitCommand(line)
	if len(parts) <= 1 {
		parts = []string{line}
	}
	return h.judge(ctx, pc, line, parts...)
}

// JudgeBrowserInput asks the policy about what ws typed. The first piece of a
// line is judged as it comes; the line is then kept until it is complete, since
// a command typed key by key would escape judgement, and judged command by
// command.
func (h *TermHub) JudgeBrowserInput(
	ctx context.Context, workerID string, ws BrowserConn, data string,
) (InputVerdict, error) {
	pc, err := h.preparePolicyContext(ctx, ws, workerID, strp("input"))
	if err != nil {
		return InputVerdict{}, err
	}
	if !strings.ContainsAny(data, lineEnds) && !h.State.HasPartialLine(ws) {
		if verdict, err := h.judge(ctx, pc, data, data); err != nil || !verdict.Allowed() {
			return verdict, err
		}
	}
	line, complete := h.State.BufferAndGetCommand(ws, data)
	if !complete {
		return InputVerdict{Buffered: true}, nil
	}
	return h.judgeLine(ctx, pc, line)
}

// RESTInput is what becomes of the keys sent under a REST lease.
type RESTInput struct {
	InputVerdict
	// Reason says why nothing was judged or held: one of the RESTInput
	// constants, "" when something was.
	Reason string
	// RequestID and ExpiresAt are the pending approval's, for held input.
	RequestID string
	ExpiresAt float64
}

// Why keys sent under a REST lease were not taken.
const (
	RESTInputInvalidLease = "invalid_lease"
	RESTInputWaiting      = "waiting"
	RESTInputTooLong      = "too_long"
	RESTInputCollision    = "collision"
)

// AdmitRESTInput asks the policy about keys sent under lease hijackID, and
// holds the command for approval when it says so. The same policy judges a
// browser's input: without it here, whoever may take a session over could type
// what it forbids. A line that is not complete is kept on the lease, and goes
// with it, and nothing further is taken while an approval is pending: a request
// gets an answer, so its caller can wait. Port of rest_input.admit_rest_input.
func (h *TermHub) AdmitRESTInput(
	ctx context.Context, workerID, hijackID string, caller BrowserConn, keys string,
) (RESTInput, error) {
	if h.IsNoOpPolicyGate() {
		return RESTInput{InputVerdict: InputVerdict{Decision: AllowDecision(), Command: keys}}, nil
	}
	hasPartialLine := false
	if reason := h.withWaitingLease(workerID, hijackID, func(lease *HijackSession) string {
		hasPartialLine = lease.InputLine != ""
		return ""
	}); reason != "" {
		return RESTInput{Reason: reason}, nil
	}
	pc, err := h.preparePolicyContext(ctx, caller, workerID, strp("input"))
	if err != nil {
		return RESTInput{}, err
	}
	if !hasPartialLine && !strings.ContainsAny(keys, lineEnds) {
		if verdict, err := h.judge(ctx, pc, keys, keys); err != nil || !verdict.Allowed() {
			return h.settleRESTInput(ctx, pc, hijackID, verdict, err)
		}
	}
	line := ""
	if reason := h.withWaitingLease(workerID, hijackID, func(lease *HijackSession) string {
		line, lease.InputLine = lease.InputLine+keys, ""
		if runeLen(line) > h.maxBufferChars {
			return RESTInputTooLong
		}
		if !strings.ContainsAny(line, lineEnds) {
			line, lease.InputLine = "", line
		}
		return ""
	}); reason != "" {
		return RESTInput{Reason: reason}, nil
	}
	if line == "" {
		return RESTInput{InputVerdict: InputVerdict{Buffered: true}}, nil
	}
	verdict, err := h.judgeLine(ctx, pc, line)
	return h.settleRESTInput(ctx, pc, hijackID, verdict, err)
}

// withWaitingLease calls use with the live lease hijackID under the hub lock,
// and returns what it returns, or why the lease cannot take input.
func (h *TermHub) withWaitingLease(workerID, hijackID string, use func(*HijackSession) string) string {
	h.lock.Lock()
	defer h.lock.Unlock()
	st := h.registry.Get(workerID)
	if st == nil || !h.claimOwnsInput(st, ownedInputClaim{restID: hijackID}) {
		return RESTInputInvalidLease
	}
	if st.HijackSession.AwaitingApproval != "" {
		return RESTInputWaiting
	}
	return use(st.HijackSession)
}

// settleRESTInput holds the command of a verdict that says so, telling the
// worker's browsers that somebody has to decide it.
func (h *TermHub) settleRESTInput(
	ctx context.Context, pc PolicyContext, hijackID string, verdict InputVerdict, err error,
) (RESTInput, error) {
	held := RESTInput{InputVerdict: verdict}
	if err != nil || verdict.Decision.Action != "hold" {
		return held, err
	}
	request := h.newApprovalRequest(pc.WorkerID, verdict.Command, verdict.Decision)
	request.SubmitterID = pc.ClientID
	request.RESTHijackID = hijackID
	held.RequestID, held.ExpiresAt = request.ID, request.ExpiresAt
	held.Reason = h.withWaitingLease(pc.WorkerID, hijackID, func(lease *HijackSession) string {
		if !h.Approvals.Add(request) {
			return RESTInputCollision
		}
		lease.AwaitingApproval = request.ID
		return ""
	})
	if held.Reason == "" {
		_ = h.Router.Broadcast(ctx, pc.WorkerID, approvalPendingFrame(request))
	}
	return held, nil
}

// releaseRESTInput lets the lease that waits for request, if one does, type
// again. Port of _release_rest_input.
func (h *TermHub) releaseRESTInput(request *ApprovalRequest) {
	h.lock.Lock()
	defer h.lock.Unlock()
	st := h.registry.Get(request.WorkerID)
	if st != nil && st.HijackSession != nil && st.HijackSession.AwaitingApproval == request.ID {
		st.HijackSession.AwaitingApproval = ""
	}
}

// newApprovalRequest is the request to hold command, as decision has it.
func (h *TermHub) newApprovalRequest(workerID, command string, decision PolicyDecision) *ApprovalRequest {
	id := ""
	if decision.RequestID != nil {
		id = *decision.RequestID
	}
	if id == "" {
		id = h.newID()
	}
	now := h.clock.Wall()
	return &ApprovalRequest{
		ID: id, WorkerID: workerID, Command: command, Status: ApprovalPending,
		CreatedAt: now, ExpiresAt: now + float64(decision.TimeoutS),
	}
}

func approvalPendingFrame(request *ApprovalRequest) map[string]any {
	return map[string]any{
		"type":       "approval_pending",
		"command":    request.Command,
		"request_id": request.ID,
		"expires_at": request.ExpiresAt,
	}
}

// tellBrowser sends ws an error frame, best effort.
func tellBrowser(ctx context.Context, ws BrowserConn, message string) {
	frame, _ := frameToMap(frames.MakeErrorFrame(message)) // two strings always encode
	payload, _ := encodeBrowserFrame(frame)
	_ = sendToBrowser(ctx, ws, payload)
}
