//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Hub;

// Who is told that a command waits for a decision, and what became of it.
//
// Those who can decide read all of it. Whoever else is shown a held command reads it
// without its secrets: it was typed at somebody else's keyboard, and no terminal
// showed it. A held fan-out belongs to a group, which has neither browsers nor events
// of its own, so it is announced in the sessions it would type in. Nobody but those
// who can decide waits for it there.
public sealed partial class TermHub
{
    /// <summary>
    /// Whether the approval routes would let whoever opened this browser, which has this
    /// role in its session, decide about a request. Nobody can where no server says who may.
    /// </summary>
    public Func<object, string, ApprovalRequest, bool> DecidesApproval { get; set; } = (_, _, _) => false;

    /// <summary>
    /// <paramref name="text"/> as somebody may read it who is not to know the secrets in it.
    /// To be asked for the whole text, before any cut: a cut could leave part of a secret
    /// that no rule knows.
    /// </summary>
    internal static string WithoutSecrets(string text) => OutputRedaction.WithoutSecrets(text);

    private static Dictionary<string, object?> PendingFrame(ApprovalRequest request, string command) => new()
    {
        ["type"] = "approval_pending",
        ["command"] = command,
        ["request_id"] = request.Id,
        ["expires_at"] = request.ExpiresAt,
    };

    /// <summary>Tell everybody in the session of <paramref name="request"/> that it waits.</summary>
    internal Task AnnounceHoldAsync(ApprovalRequest request, CancellationToken cancellationToken) =>
        TellBrowsersAsync(
            request,
            request.WorkerId,
            PendingFrame(request, request.Command),
            PendingFrame(request, WithoutSecrets(request.Command)),
            cancellationToken);

    /// <summary>Tell those who can decide, in each session of a held fan-out, that it waits.</summary>
    internal async Task AnnounceFanoutHoldAsync(ApprovalRequest request, CancellationToken cancellationToken)
    {
        foreach (var workerId in request.WorkerIds)
        {
            await TellBrowsersAsync(request, workerId, PendingFrame(request, request.Command), null, cancellationToken).ConfigureAwait(false);
        }
    }

    /// <summary>
    /// Tell the browsers of a session what became of an approval, and keep it as an
    /// event, which is how watchers and webhooks hear of it. What became of a fan-out is
    /// told in each of its sessions, to those who could have decided.
    /// </summary>
    private async Task AnnounceOutcomeAsync(ApprovalRequest request, string outcome, string? detail, CancellationToken cancellationToken)
    {
        var result = new Dictionary<string, object?> { ["request_id"] = request.Id, ["outcome"] = outcome, ["detail"] = detail };
        var frame = new Dictionary<string, object?>(result) { ["type"] = "approval_resolved" };
        IReadOnlyList<string> sessions = request.IsFanout ? request.WorkerIds : [request.WorkerId];
        foreach (var workerId in sessions)
        {
            await TellBrowsersAsync(request, workerId, frame, request.IsFanout ? null : frame, cancellationToken).ConfigureAwait(false);
            Router.AppendEvent(workerId, "approval_resolved", new(result));
        }
    }

    /// <summary>Show a browser that just connected what waits in its session, if it can decide about it.</summary>
    internal async Task ShowPendingApprovalsAsync(string workerId, IWorkerWs browser, string role, CancellationToken cancellationToken)
    {
        foreach (var listed in Approvals.PendingApprovals()
            .Where(one => one.WorkerId == workerId || one.WorkerIds.Contains(workerId))
            .Where(one => DecidesApproval(browser, role, one)))
        {
            // It may have been decided while the one before it was sent, and the browser was told so then.
            if (Approvals.Get(listed.Id) is { Status: ApprovalStatus.Pending } request)
            {
                await browser.SendTextAsync(ControlChannelCodec.EncodeControlFrame(PendingFrame(request, request.Command)), cancellationToken)
                    .ConfigureAwait(false);
            }
        }
    }

    /// <summary>
    /// Send each browser of a session one of two frames, by whether it can decide about the
    /// request; null is none. Whoever only watches gets neither.
    /// </summary>
    private Task TellBrowsersAsync(
        ApprovalRequest request, string workerId, Dictionary<string, object?> deciders, Dictionary<string, object?>? others, CancellationToken cancellationToken)
    {
        List<(object Ws, string Role)> browsers;
        lock (SharedLock)
        {
            browsers = Registry.Get(workerId)?.Browsers
                .Where(one => !StartupPendingBrowsers.Contains(one.Key) && IsFor(one.Key, forPeople: true))
                .Select(one => (one.Key, one.Value)).ToList() ?? [];
        }

        var whole = ControlChannelCodec.EncodeControlFrame(deciders);
        var rest = others is null ? null : ControlChannelCodec.EncodeControlFrame(others);
        return Conn.DeliverToBrowsersAsync(
            workerId,
            browsers.Select(one => (one.Ws, Frame: DecidesApproval(one.Ws, one.Role, request) ? whole : rest))
                .Where(one => one.Frame is not null).Select(one => (one.Ws, one.Frame!)),
            cancellationToken);
    }
}
