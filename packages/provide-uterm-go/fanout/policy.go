//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

package fanout

import (
	"context"
	"strings"

	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/hub"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/screen"
	"github.com/provide-io/provide-uterm/packages/provide-uterm-go/serverauth"
)

const (
	// approvalTimeoutS is how long a held command waits for a decision.
	approvalTimeoutS = 300
	blockedByPolicy  = "Command blocked by fan-out policy"
	noApprovalStore  = "fan-out approval could not be recorded"
)

// PolicyGate decides whether a command may go to a group. A gate that cannot
// decide says deny. Port of ext.FanOutPolicyGate.
type PolicyGate interface {
	InterceptFanout(ctx context.Context, command string, pc hub.PolicyContext, groupID string) hub.PolicyDecision
}

// ask puts d to the policy. Port of _ask_policy.
func (c *Controller) ask(ctx context.Context, d *dispatch) hub.PolicyDecision {
	if c.policy == nil {
		return hub.AllowDecision()
	}
	role, action := strongestRole(d.principal), "fanout_send"
	// A group is of its maker, and what it types in is of the tenant of each member.
	tenants := make(map[string]any, len(d.group.WorkerIDs))
	for _, workerID := range d.group.WorkerIDs {
		tenants[workerID] = nil
		if tenant := c.hub.SessionTenant(workerID); tenant != nil {
			tenants[workerID] = *tenant
		}
	}
	return c.policy.InterceptFanout(ctx, d.command, hub.PolicyContext{
		WorkerID: approvalWorker(d.group.GroupID),
		ClientID: d.principal.SubjectID,
		TenantID: d.principal.TenantID,
		Role:     &role,
		Action:   &action,
		Metadata: map[string]any{"is_fanout": true, "group_id": d.group.GroupID, "session_tenant_ids": tenants},
	}, d.group.GroupID)
}

func strongestRole(principal *serverauth.Principal) string {
	for _, role := range []string{"admin", "operator"} {
		if principal.Roles.Has(role) {
			return role
		}
	}
	return "viewer"
}

func refusal(decision hub.PolicyDecision) string {
	if decision.Reason != nil && *decision.Reason != "" {
		return *decision.Reason
	}
	return blockedByPolicy
}

// approvalWorker is what stands for the group where an approval names a worker.
func approvalWorker(groupID string) string { return "group:" + groupID }

// hold keeps d until somebody decides it.
func (c *Controller) hold(ctx context.Context, d *dispatch) Result {
	now := c.clock.Wall()
	request := &hub.ApprovalRequest{
		ID: c.newID(), WorkerID: approvalWorker(d.group.GroupID), SubmitterID: d.principal.SubjectID,
		SubmitterTenantID: d.principal.TenantID,
		Command:           d.command, Status: hub.ApprovalPending, CreatedAt: now, ExpiresAt: now + approvalTimeoutS,
		GroupID: &d.group.GroupID, IsFanout: true, WorkerIDs: d.group.WorkerIDs, Held: d,
	}
	if c.approvals == nil || !c.approvals.Add(request) {
		return c.refusedResult(d.group.GroupID, d.command, noApprovalStore)
	}
	// A group has no events of its own; those of the sessions it would type in
	// are what somebody who decides about them reads.
	const shown = 500
	command := screen.FirstChars(hub.WithoutSecrets(d.command), shown)
	for _, workerID := range d.group.WorkerIDs {
		_, _ = c.hub.AppendEventData(ctx, workerID, "terminal.fanout.hold", map[string]any{
			"group_id": d.group.GroupID, "command": command,
			"request_id": request.ID, "principal": d.principal.SubjectID,
		})
	}
	c.hub.AnnounceFanoutHold(ctx, request)
	result := c.emptyResult(d.group.GroupID, d.command)
	result.SendID, result.ApprovalID = request.ID, request.ID
	return result
}

// Resolution is what became of a decision about a held command.
type Resolution struct {
	// Resolved is false when the request was not pending any more.
	Resolved bool
	// Delivered is false when the command was approved and reached nobody.
	Delivered bool
	// Detail says why not, or that it did not reach all; "" when there is nothing
	// to say.
	Detail string
	// Result is what the members answered.
	Result Result
}

// Explained is Detail for who decided: with the members that were not reached.
// They are not the business of whoever reads the events of another.
func (r Resolution) Explained() string {
	if r.Result.Error != "" || len(r.Result.FailedSessions) == 0 {
		return r.Detail
	}
	return r.Detail + ":" + strings.Join(r.Result.FailedSessions, ",")
}

// Resolve decides request, a command that [Controller.Send] held, once. Approved,
// it is authorized again and put to the policy again: either may have come to
// forbid it since. That the policy would hold it once more is what the approval
// is for. Port of the fan-out half of core_orchestration.resolve_approval.
func (c *Controller) Resolve(ctx context.Context, request *hub.ApprovalRequest, approve bool) Resolution {
	status := hub.ApprovalRejected
	if approve {
		status = hub.ApprovalApproved
	}
	held, ok := request.Held.(*dispatch)
	if !ok || c.approvals == nil || !c.approvals.ClaimRevision(request.ID, request.Revision, status) {
		return Resolution{}
	}
	if !approve {
		c.hub.AnnounceFanoutOutcome(ctx, request, "rejected", "")
		return Resolution{Resolved: true, Delivered: true}
	}
	resolution, outcome := delivery(c.release(ctx, held)), "approved"
	if !resolution.Delivered {
		outcome = "refused"
		c.approvals.SetStatusRevision(request.ID, request.Revision, hub.ApprovalRefused)
	}
	c.hub.AnnounceFanoutOutcome(ctx, request, outcome, resolution.Detail)
	return resolution
}

// release sends a held command. Port of release_approved_command.
func (c *Controller) release(ctx context.Context, held *dispatch) Result {
	groupID, command := held.group.GroupID, held.command
	d, err := c.authorize(ctx, groupID, command, held.principal, held.quiesceMS, held.maxResponseMS)
	if err != nil {
		return c.refusedResult(groupID, command, err.Error())
	}
	if d == nil {
		return c.refusedResult(groupID, command, "fan-out group not found")
	}
	switch decision := c.ask(ctx, d); decision.Action {
	case "allow", "hold":
		return c.dispatch(ctx, d)
	default:
		return c.refusedResult(groupID, command, refusal(decision))
	}
}

func delivery(result Result) Resolution {
	reached := false
	for _, session := range result.Results {
		reached = reached || session.OK
	}
	resolution := Resolution{Resolved: true, Delivered: reached, Result: result}
	failed := len(result.FailedSessions) != 0
	switch {
	case result.Error != "":
		resolution.Detail = "fanout_error:" + result.Error
	case failed && reached:
		resolution.Detail = "fanout_partial_failure"
	case failed:
		resolution.Detail = "fanout_delivery_failed"
	case !reached:
		resolution.Detail = "fanout_no_targets"
	}
	return resolution
}
