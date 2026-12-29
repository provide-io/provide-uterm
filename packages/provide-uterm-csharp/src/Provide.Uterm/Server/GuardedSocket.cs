//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;

namespace Provide.Uterm.Server;

/// <summary>
/// A socket that ends with the right it was opened with. A close from outside would wait for
/// the other end to agree, and until it does the socket goes on being read. Here the route finds
/// it closed at once and does what it does for any, the release of a lease included; nothing
/// more goes out; and only then is the other end told why (<see cref="TellAsync"/>).
/// </summary>
internal sealed class GuardedSocket(WebSocket inner, Visit visit, Visits visits) : WebSocket
{
    // What is still being received when the visit ends may not land in what a reader has given back.
    private byte[] _received = [];
    private Task<WebSocketReceiveResult>? _receiving;

    public override WebSocketState State => visit.End is null ? inner.State : WebSocketState.Closed;

    public override WebSocketCloseStatus? CloseStatus => inner.CloseStatus;

    public override string? CloseStatusDescription => inner.CloseStatusDescription;

    public override string? SubProtocol => inner.SubProtocol;

    // Whoever finds it ended may give it up, but not so that nobody hears why.
    public override void Abort()
    {
        if (visit.End is null) inner.Abort();
    }

    public override void Dispose()
    {
        if (visit.End is null) inner.Dispose();
    }

    public override async Task<WebSocketReceiveResult> ReceiveAsync(ArraySegment<byte> buffer, CancellationToken cancellationToken)
    {
        await visits.SettleAsync(visit).ConfigureAwait(false);
        if (visit.End is null)
        {
            var receiving = _receiving ??= StartReceiving(buffer.Count, cancellationToken);
            await Task.WhenAny(receiving, visit.Ended).ConfigureAwait(false);
            if (visit.End is null)
            {
                _receiving = null;
                var result = await receiving.ConfigureAwait(false);
                _received.AsSpan(0, result.Count).CopyTo(buffer);
                return result;
            }
        }

        return new WebSocketReceiveResult(0, WebSocketMessageType.Close, endOfMessage: true);
    }

    public override async Task SendAsync(
        ArraySegment<byte> buffer, WebSocketMessageType messageType, bool endOfMessage, CancellationToken cancellationToken)
    {
        await visits.SettleAsync(visit).ConfigureAwait(false);
        if (visit.End is null) await inner.SendAsync(buffer, messageType, endOfMessage, cancellationToken).ConfigureAwait(false);
    }

    public override async Task CloseAsync(WebSocketCloseStatus closeStatus, string? statusDescription, CancellationToken cancellationToken)
    {
        await visits.SettleAsync(visit).ConfigureAwait(false);
        if (visit.End is null) await inner.CloseAsync(closeStatus, statusDescription, cancellationToken).ConfigureAwait(false);
    }

    public override async Task CloseOutputAsync(WebSocketCloseStatus closeStatus, string? statusDescription, CancellationToken cancellationToken)
    {
        await visits.SettleAsync(visit).ConfigureAwait(false);
        if (visit.End is null) await inner.CloseOutputAsync(closeStatus, statusDescription, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// Say why it has ended, unless it was closed before, and wait no longer than
    /// <paramref name="grace"/> for the other end to agree.
    /// </summary>
    internal async Task TellAsync(End end, TimeSpan grace)
    {
        using (inner)
        {
            if (inner.State is not (WebSocketState.Open or WebSocketState.CloseReceived)) return;
            using var limit = new CancellationTokenSource(grace);
            try
            {
                await inner.CloseOutputAsync((WebSocketCloseStatus)end.Code, end.Reason, limit.Token).ConfigureAwait(false);
                while (inner.State == WebSocketState.CloseSent)
                {
                    // What was on its way is no longer read by anybody.
                    var receiving = _receiving ?? StartReceiving(1024, limit.Token);
                    _receiving = null;
                    await receiving.WaitAsync(limit.Token).ConfigureAwait(false);
                }
            }
            catch (Exception)
            {
                // Whoever has gone away already need not be told.
                inner.Abort();
            }
        }
    }

    private Task<WebSocketReceiveResult> StartReceiving(int count, CancellationToken cancellationToken)
    {
        if (_received.Length < count) _received = new byte[count];
        return inner.ReceiveAsync(new ArraySegment<byte>(_received, 0, count), cancellationToken);
    }
}

/// <summary>Has the socket of a request be a <see cref="GuardedSocket"/>.</summary>
internal sealed class GuardedSocketFeature(IHttpWebSocketFeature inner, Visit visit, Visits visits) : IHttpWebSocketFeature
{
    internal GuardedSocket? Socket { get; private set; }

    public bool IsWebSocketRequest => inner.IsWebSocketRequest;

    public async Task<WebSocket> AcceptAsync(WebSocketAcceptContext context) =>
        Socket = new GuardedSocket(await inner.AcceptAsync(context).ConfigureAwait(false), visit, visits);
}
