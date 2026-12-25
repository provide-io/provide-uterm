//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>
/// The browser-input approval pipeline: the policy gate that can hold a
/// keystroke for an admin decision, the parked browser whose further keystrokes
/// are buffered rather than forwarded, and the sweep that retires a decision
/// nobody made. Port of Go <c>server/approvals_flow.go</c> + <c>sweeps.go</c>.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>How often expired approvals are retired. Matches Go's <c>approvalSweepInterval</c>.</summary>
    private static readonly TimeSpan DefaultApprovalSweepInterval = TimeSpan.FromSeconds(30);

    private CancellationTokenSource? _approvalSweepCts;
    private Task? _approvalSweepTask;

    /// <summary>Process one browser input frame through the approval pipeline.</summary>
    /// <remarks>
    /// A parked browser buffers, and is told when the buffer overflows. Without a
    /// policy its input is forwarded, however long: this port has never enforced
    /// the length cap there. With one, the cap and the capability fence come first,
    /// and what the policy allows is typed at the fenced generation.
    /// </remarks>
    private async Task HandleBrowserInputAsync(
        string workerId,
        BrowserWsConn conn,
        string text,
        CancellationToken ct)
    {
        // The parked check and the buffer append are one hub transition. If an
        // approval concurrently unparked this browser, fall through to normal
        // fenced delivery rather than dropping the keystroke.
        var (held, tooLong) = _deps.Hub.TryHoldBrowserInput(conn, text);
        if (held)
        {
            if (tooLong) await TermHub.SendInputErrorAsync(conn, "Input too long.", ct).ConfigureAwait(false);
            return;
        }

        if (_deps.Hub.IsNoOpPolicyGate)
        {
            _ = await SendBrowserInputAsync(workerId, conn, text, ct).ConfigureAwait(false);
            return;
        }

        if (text.Length > _deps.Hub.MaxInputChars)
        {
            await TermHub.SendInputErrorAsync(conn, "Input too long.", ct).ConfigureAwait(false);
            return;
        }

        var (generation, allowed) = _deps.Hub.BrowserInputFence(workerId, conn);
        if (allowed
            && (await _deps.Hub.AdmitBrowserInputAsync(workerId, conn, text, generation, ct).ConfigureAwait(false)).Text is { } typed)
        {
            _ = await _deps.Hub.Lease.SendBrowserInputAtGenerationAsync(workerId, conn, generation, typed, ct)
                .ConfigureAwait(false);
        }
    }

    /// <summary>
    /// Start the approval sweep. Port of Go <c>StartSweeps</c>'s approval leg:
    /// pending requests past their deadline become <c>timeout</c> (releasing the
    /// browser they parked), and long-settled ones are pruned.
    /// </summary>
    private void StartApprovalSweep()
    {
        var interval = _deps.ApprovalSweepInterval ?? DefaultApprovalSweepInterval;
        if (interval <= TimeSpan.Zero) return;
        _approvalSweepCts = new CancellationTokenSource();
        _approvalSweepTask = RunApprovalSweepAsync(interval, _approvalSweepCts.Token);
    }

    private async Task RunApprovalSweepAsync(TimeSpan interval, CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            try
            {
                await Task.Delay(interval, ct).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return; // Stopping the server stops the sweep.
            }

            _deps.Hub.Approvals.CleanupExpired();
        }
    }

    private async Task StopApprovalSweepAsync()
    {
        if (_approvalSweepCts is null) return;
        await _approvalSweepCts.CancelAsync().ConfigureAwait(false);
        if (_approvalSweepTask is not null)
        {
            await _approvalSweepTask.ConfigureAwait(false);
            _approvalSweepTask = null;
        }

        _approvalSweepCts.Dispose();
        _approvalSweepCts = null;
    }
}
