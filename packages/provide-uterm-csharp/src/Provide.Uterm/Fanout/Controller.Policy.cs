//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Fanout;

// What the fan-out policy lets through, and a held command once it is approved.
public sealed partial class Controller
{
    private const string BlockedByPolicy = "Command blocked by fan-out policy";

    /// <summary>
    /// Ask the policy whether to send. Null to go on; otherwise the answer, since
    /// the command was refused or waits for an approval.
    /// </summary>
    /// <param name="approved">
    /// Whether this is the release of an approved command. It is judged again, since
    /// the policy may have come to forbid it. That it would hold it once more is what
    /// the approval is for.
    /// </param>
    private async Task<Result?> AskPolicyAsync(
        string groupId, List<string> members, string data, Principal principal, int quiesceMs, int maxResponseMs, bool approved, CancellationToken ct)
    {
        if (_policyGate is null)
        {
            return null;
        }

        var context = new PolicyContext
        {
            WorkerId = "group:" + groupId,
            ClientId = principal.SubjectId,
            TenantId = principal.TenantId,
            Role = PolicyContext.StrongestRole(principal.Roles),
            Action = "fanout_send",
            Metadata = new Dictionary<string, object?>
            {
                ["is_fanout"] = true,
                ["group_id"] = groupId,
                // The group is of its maker, and what it types in is of the tenant of each member.
                ["session_tenant_ids"] = members.Distinct().ToDictionary(id => id, id => (object?)_hub?.TenantOf(id)),
            },
        };
        var decision = await _policyGate.InterceptFanoutAsync(data, context, groupId, ct).ConfigureAwait(false);
        if (decision.Action == PolicyActions.Allow || (approved && decision.Action == PolicyActions.Hold))
        {
            return null;
        }

        if (decision.Action != PolicyActions.Hold)
        {
            return Refusal(groupId, data, string.IsNullOrEmpty(decision.Reason) ? BlockedByPolicy : decision.Reason);
        }

        var approvalId = _hub is null ? null : await _hub.HoldAsync(
            groupId, members, data, principal,
            release => ReleaseAsync(groupId, data, principal, quiesceMs, maxResponseMs, release), ct).ConfigureAwait(false);
        return approvalId is null
            ? Refusal(groupId, data, "fan-out approval store is unavailable")
            : new Result
            {
                GroupId = groupId,
                SendId = approvalId,
                Command = data,
                SentAt = Now(),
                ApprovalId = approvalId,
            };
    }

    /// <summary>Send a command that was held and is now approved. Its sender must still be allowed to.</summary>
    private async Task<ApprovalDelivery> ReleaseAsync(
        string groupId, string data, Principal principal, int quiesceMs, int maxResponseMs, CancellationToken ct)
    {
        Result result;
        try
        {
            result = await SendAsync(groupId, data, principal, quiesceMs, maxResponseMs, approved: true, ct).ConfigureAwait(false);
        }
        catch (FanoutAuthorizationException refused)
        {
            return new ApprovalDelivery(false, "fanout_error:" + refused.Message);
        }

        var delivered = result.Results.Exists(session => session.Ok);
        return new ApprovalDelivery(
            delivered,
            result.Error is not null ? "fanout_error:" + result.Error
                : result.FailedSessions.Count > 0 ? (delivered ? "fanout_partial_failure" : "fanout_delivery_failed")
                : delivered ? null
                : "fanout_no_targets",
            result.FailedSessions);
    }

    private Result Refusal(string groupId, string data, string error) => new()
    {
        GroupId = groupId,
        SendId = _newId(),
        Command = data,
        SentAt = Now(),
        Error = error,
    };

    private static double Now() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
}
