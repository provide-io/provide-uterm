//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    /// <summary>A browser asks for the hijack of its session. Port of <c>_handle_hijack_request</c>.</summary>
    private async Task RequestHijackAsync(string workerId, BrowserWsConn conn, CancellationToken ct)
    {
        if (conn.Role != "admin")
        {
            await SendErrorAsync(conn, "Hijack requires admin role.", ct).ConfigureAwait(false);
            return;
        }

        var (ok, reason) = await _deps.Hub.Lease.TryAcquireWsAsync(workerId, conn, ct: ct).ConfigureAwait(false);
        if (ok)
        {
            await _deps.Hub.BroadcastHijackStateAsync(workerId, ct).ConfigureAwait(false);
            _deps.Hub.Metric("hijack_acquires_total", 1);
            _deps.Hub.AppendEventData(workerId, "hijack_acquired", new Dictionary<string, object?> { ["owner"] = "dashboard_ws" });
            return;
        }

        if (reason == "open_mode")
        {
            await SendErrorAsync(conn, "Hijack not available in open input mode.", ct).ConfigureAwait(false);
            return;
        }

        if (reason == "already_hijacked") _deps.Hub.Metric("hijack_conflicts_total", 1);
        await SendErrorAsync(
            conn,
            reason == "no_worker" ? "No worker connected for this session." : "Already hijacked by another client.",
            ct).ConfigureAwait(false);
        await conn.SendTextAsync(
            ControlChannelCodec.EncodeControlFrame(_deps.Hub.Router.HijackStateMsgFor(workerId, conn)), ct).ConfigureAwait(false);
    }

    /// <summary>A browser gives the hijack up, if it has it. Port of <c>_handle_hijack_release</c>.</summary>
    private async Task ReleaseHijackAsync(string workerId, BrowserWsConn conn, CancellationToken ct)
    {
        if (!(await _deps.Hub.Lease.TryReleaseWsAsync(workerId, conn, ct).ConfigureAwait(false)).Released) return;
        await _deps.Hub.BroadcastHijackStateAsync(workerId, ct).ConfigureAwait(false);
        _deps.Hub.Metric("hijack_releases_total", 1);
        _deps.Hub.AppendEventData(workerId, "hijack_released", new Dictionary<string, object?> { ["owner"] = "dashboard_ws" });
    }

    private static Task SendErrorAsync(BrowserWsConn conn, string message, CancellationToken ct) => conn.SendTextAsync(
        ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "error", ["message"] = message }), ct);

    /// <summary>Have the worker do one step for the browser that has the lease; anybody else is not answered.</summary>
    private async Task StepAsync(string workerId, BrowserWsConn conn, CancellationToken ct)
    {
        if (_deps.Hub.Lease.TouchIfOwner(workerId, conn) is null) return;
        var why = HijackLeaseManager.TunnelNotStepped;
        if (_deps.Hub.Registry.Get(workerId) is { IsTunnelWorker: false })
        {
            var (isSent, _) = await _deps.Hub.Conn.SendWorkerAsync(
                workerId,
                new()
                {
                    ["type"] = "control",
                    ["action"] = "step",
                    ["owner"] = "dashboard",
                    ["lease_s"] = 0,
                    ["ts"] = _clock.Wall(),
                },
                ct).ConfigureAwait(false);
            if (isSent)
            {
                _deps.Hub.Metric("hijack_steps_total", 1);
                _deps.Hub.AppendEventData(workerId, "hijack_step", new() { ["owner"] = "dashboard_ws" });
                return;
            }

            why = "No worker connected for this session.";
        }

        await SendErrorAsync(conn, why, ct).ConfigureAwait(false);
    }
}
