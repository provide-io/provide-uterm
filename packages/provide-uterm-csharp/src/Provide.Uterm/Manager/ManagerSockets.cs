//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using System.Net.WebSockets;
using System.Text.Json;
using System.Threading.Channels;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.DependencyInjection;

namespace Provide.Uterm.Manager;

public sealed partial class ManagerServer
{
    private async Task SocketAsync(HttpContext context)
    {
        var allowed = _token is null || ManagerAuth.IsOperator(context.Request.Query["token"].FirstOrDefault()?.Trim() ?? "", _token);
        var path = context.Request.Path.Value;
        if (allowed && path is not ("/ws/swarm" or "/ws/mcp-client"))
        {
            context.Response.StatusCode = 404;
            return;
        }

        using var socket = await context.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
        var stopping = context.RequestServices.GetRequiredService<IHostApplicationLifetime>().ApplicationStopping;
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(stopping, context.RequestAborted);
        if (!allowed)
        {
            await socket.CloseOutputAsync((WebSocketCloseStatus)4403, "", stop.Token).ConfigureAwait(false);
            return;
        }

        // A slow viewer needs only the latest status. Never hold fleet operations up on a write.
        var changes = Channel.CreateBounded<bool>(1);
        void Changed() => changes.Writer.TryWrite(true);
        var swarm = path == "/ws/swarm";
        if (swarm) _manager.Changed += Changed;
        else { Interlocked.Increment(ref _manager.Clients); _manager.HadClient = true; }
        var read = ReadAsync();
        var send = SendAsync();
        try
        {
            await Task.WhenAny(read, send).ConfigureAwait(false);
            // End an idle writer normally when its peer has sent a close.
            // Cancel outstanding network operations, including a blocked send.
            changes.Writer.TryComplete();
            stop.Cancel();
            await Task.WhenAll(read, send).ConfigureAwait(false);
        }
        catch (Exception e) when (e is OperationCanceledException or WebSocketException) { }
        finally
        {
            if (swarm) _manager.Changed -= Changed;
            else Interlocked.Decrement(ref _manager.Clients);
        }

        if (socket.State == WebSocketState.CloseReceived)
        {
            await socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", context.RequestAborted).ConfigureAwait(false);
        }

        async Task ReadAsync()
        {
            var buffer = new byte[4096];
            while ((await socket.ReceiveAsync(buffer.AsMemory(), stop.Token).ConfigureAwait(false)).MessageType != WebSocketMessageType.Close) { }
        }

        async Task SendAsync()
        {
            while (await changes.Reader.WaitToReadAsync().ConfigureAwait(false))
            {
                if (!changes.Reader.TryRead(out _) || stop.IsCancellationRequested) break;
                var status = JsonSerializer.SerializeToUtf8Bytes(await _manager.SnapshotAsync(stop.Token).ConfigureAwait(false));
                await socket.SendAsync(status.AsMemory(), WebSocketMessageType.Text, true, stop.Token).ConfigureAwait(false);
            }
        }
    }
}
