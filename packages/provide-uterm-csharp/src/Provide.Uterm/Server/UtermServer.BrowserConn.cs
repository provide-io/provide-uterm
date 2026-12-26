//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

// A browser's connection, behind an outbox: it may read as slowly as it likes without anybody else noticing.
public sealed partial class UtermServer
{
    // The browsers of each session that has some, under a lock of its own.
    private readonly Dictionary<string, SessionPace> _paces = new(StringComparer.Ordinal);

    private BrowserConn OpenBrowserConn(string workerId, WebSocket ws, Principal principal, string role, bool onlyWatches, string linkToken)
    {
        var conn = new BrowserConn(ws, principal) { Role = role, OnlyWatches = onlyWatches, Holder = ResumeTokenStore.HolderOf(principal, linkToken) };
        lock (_paces)
        {
            if (!_paces.TryGetValue(workerId, out var pace)) _paces[workerId] = pace = new SessionPace();
            conn.Outbox = new BrowserOutbox(pace, new OutboxOptions
            {
                Deliver = conn.DeliverAsync,
                Close = conn.CloseUnderAsync,
                LastScreen = () => ScreenForAsync(workerId, conn),
                AskForScreen = () => _deps.Hub.Presence.RequestSnapshotAsync(workerId),
                IdleLimit = _deps.Hub.WsIdleTimeout,
                Log = said => _deps.Hub.Log("info", $"{said} worker_id={workerId}"),
            });
        }

        return conn;
    }

    private async Task PutAwayAsync(string workerId, BrowserConn conn)
    {
        await conn.Outbox!.StopAsync().ConfigureAwait(false);
        lock (_paces)
        {
            if (_paces.TryGetValue(workerId, out var pace) && pace.IsEmpty) _paces.Remove(workerId);
        }
    }

    /// <summary>The frame of a session's last screen, as a browser may see it; null for none.</summary>
    private async Task<string?> ScreenForAsync(string workerId, BrowserConn conn)
    {
        var screen = await _deps.Hub.GetLastSnapshotForAsync(_deps.Hub.PreparePolicyContext(workerId, conn, "output")).ConfigureAwait(false);
        return screen is null ? null : ControlChannelCodec.EncodeControlFrame(screen);
    }

    private sealed class BrowserConn(WebSocket ws, Principal principal) : BrowserWsConn(ws, principal)
    {
        public BrowserOutbox? Outbox { get; set; }

        public override Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
            Outbox!.SendAsync(payload, cancellationToken);

        public override Task CloseOutputAsync(WebSocketCloseStatus status, string reason) => Outbox!.CloseAsync(status, reason);

        internal Task DeliverAsync(string payload) => base.SendTextAsync(payload, CancellationToken.None);

        internal Task CloseUnderAsync(WebSocketCloseStatus status, string reason) => base.CloseOutputAsync(status, reason);
    }
}
