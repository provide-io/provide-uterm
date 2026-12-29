//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>
/// The browser-input approval pipeline: the policy gate that can hold a
/// keystroke for an admin decision, and the parked browser whose further keystrokes
/// are buffered rather than forwarded. Port of Go <c>server/approvals_flow.go</c>.
/// </summary>
public sealed partial class UtermServer
{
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
            if (await SendBrowserInputAsync(workerId, conn, text, ct).ConfigureAwait(false)) _deps.Hub.RecordBrowserInput(workerId, text);
            return;
        }

        if (CodePoints.Count(text) > _deps.Hub.MaxInputChars)
        {
            await TermHub.SendInputErrorAsync(conn, "Input too long.", ct).ConfigureAwait(false);
            return;
        }

        var (generation, allowed) = _deps.Hub.BrowserInputFence(workerId, conn);
        if (allowed
            && (await _deps.Hub.AdmitBrowserInputAsync(workerId, conn, text, generation, ct).ConfigureAwait(false)).Text is { } typed
            && await _deps.Hub.Lease.SendBrowserInputAtGenerationAsync(workerId, conn, generation, typed, ct).ConfigureAwait(false))
        {
            _deps.Hub.RecordBrowserInput(workerId, typed);
        }
    }
}
