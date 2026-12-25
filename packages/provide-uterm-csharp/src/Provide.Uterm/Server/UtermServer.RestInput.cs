//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

// The policy on input sent under a REST lease. The same one judges a browser's
// (TermHub.AdmitBrowserInputAsync). What differs is only how the caller hears of
// it, and that nothing further is taken while an approval is pending: a request
// gets an answer, so its caller can wait. What is not delivered yet is kept on
// the lease and goes with it. Port of the reference's rest_input.py.
public sealed partial class UtermServer
{
    /// <summary>What to type for <paramref name="keys"/> under a lease, or the answer if nothing is.</summary>
    /// <remarks>
    /// With a policy, a line that is not complete is kept, since a command sent in
    /// pieces would escape judgement. The keys returned are then the whole line.
    /// </remarks>
    private async Task<(string Keys, IResult? Answer)> AdmitRestInputAsync(
        Principal principal, string workerId, string hijackId, string keys, CancellationToken ct)
    {
        if (_deps.Hub.IsNoOpPolicyGate)
        {
            return (keys, null);
        }

        bool hasPartialLine;
        lock (_deps.Hub.SharedLock)
        {
            if (WaitingLease(workerId, hijackId, out var refused) is not { } lease)
            {
                return ("", refused);
            }

            hasPartialLine = lease.InputLine.Length > 0;
        }

        var context = PolicyContext.Of(workerId, principal.SubjectId, principal.Roles.ToList(), "input");
        if (!hasPartialLine && !TermHub.EndsALine(keys)
            && await JudgeRestInputAsync(context, hijackId, keys, keys, ct).ConfigureAwait(false) is { } alone)
        {
            return ("", alone);
        }

        string command;
        lock (_deps.Hub.SharedLock)
        {
            if (WaitingLease(workerId, hijackId, out var refused) is not { } lease)
            {
                return ("", refused);
            }

            command = lease.InputLine + keys;
            lease.InputLine = "";
            if (command.Length > _deps.Hub.MaxBufferChars)
            {
                return ("", BridgeError(400, "Input too long."));
            }

            if (!TermHub.EndsALine(command))
            {
                lease.InputLine = command;
                return ("", Results.Json(new { ok = false, status = "buffered" }, JsonOpts, statusCode: 202));
            }
        }

        foreach (var part in TermHub.PartsOf(command))
        {
            if (await JudgeRestInputAsync(context, hijackId, part, command, ct).ConfigureAwait(false) is { } stopped)
            {
                return ("", stopped);
            }
        }

        return (command, null);
    }

    /// <summary>The live lease, if it can take input. Call it under the hub lock.</summary>
    private HijackSession? WaitingLease(string workerId, string hijackId, out IResult? refused)
    {
        var lease = _deps.Hub.GetRestSession(workerId, hijackId);
        refused = lease is null
            ? BridgeError(404, "Invalid or expired hijack session.")
            : lease.AwaitingApproval is null
                ? null
                : BridgeError(409, "Earlier input is waiting for approval.");
        return refused is null ? lease : null;
    }

    /// <summary>Ask the policy about <paramref name="part"/>; unless it allows it, refuse or hold <paramref name="command"/>.</summary>
    private async Task<IResult?> JudgeRestInputAsync(
        PolicyContext context, string hijackId, string part, string command, CancellationToken ct)
    {
        var decision = await _deps.Hub.JudgeInputAsync(part, context, ct).ConfigureAwait(false);
        if (decision.Action == PolicyActions.Allow)
        {
            return null;
        }

        if (decision.Action != PolicyActions.Hold)
        {
            return BridgeError(403, "Command part blocked by policy: " + part);
        }

        var now = _clock.Wall();
        var approval = new ApprovalRequest
        {
            Id = string.IsNullOrEmpty(decision.RequestId) ? Guid.NewGuid().ToString() : decision.RequestId,
            WorkerId = context.WorkerId,
            SubmitterId = context.ClientId,
            Command = command,
            CreatedAt = now,
            ExpiresAt = now + decision.TimeoutS,
            RestHijackId = hijackId,
        };
        lock (_deps.Hub.SharedLock)
        {
            if (WaitingLease(context.WorkerId, hijackId, out var refused) is not { } lease)
            {
                return refused;
            }

            if (!_deps.Hub.Approvals.Add(approval))
            {
                return BridgeError(409, "Approval request ID collision.");
            }

            lease.AwaitingApproval = approval.Id;
        }

        await _deps.Hub.Conn.BroadcastToBrowsersAsync(
            context.WorkerId,
            new Dictionary<string, object?>
            {
                ["type"] = "approval_pending",
                ["command"] = command,
                ["request_id"] = approval.Id,
                ["expires_at"] = approval.ExpiresAt,
            },
            ct).ConfigureAwait(false);
        return Results.Json(
            new { ok = false, status = "approval_required", request_id = approval.Id, expires_at = approval.ExpiresAt },
            JsonOpts,
            statusCode: 202);
    }
}
