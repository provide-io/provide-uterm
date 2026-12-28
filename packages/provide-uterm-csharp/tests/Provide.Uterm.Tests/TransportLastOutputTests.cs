//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Filters;
using Provide.Uterm.Transports;
using static Provide.Uterm.Tests.TermSessionTransportCloseLiveTests;

namespace Provide.Uterm.Tests;

/// <summary>What the peer said last is still read when a send finds it gone.</summary>
public sealed class TransportLastOutputTests
{
    private static readonly TimeSpan Wait = TimeSpan.FromSeconds(10);

    private static async Task TypeUntilItFailsAsync(IConnectionTransport transport)
    {
        for (var typed = 0; typed < 200; typed++)
        {
            try
            {
                await transport.SendAsync("x"u8.ToArray());
            }
            catch (TransportClosedException)
            {
                return;
            }

            await Task.Delay(20);
        }

        Assert.Fail("every send went well");
    }

    /// <summary>All that is received until the connection is said to be closed, which is said once.</summary>
    private static async Task<string> RestAsync(IConnectionTransport transport)
    {
        var said = new StringBuilder();
        try
        {
            while (true) said.Append(Encoding.UTF8.GetString(await transport.ReceiveAsync(4, Wait)));
        }
        catch (TransportClosedException)
        {
            // An IOException too, so that whoever reconnects does.
        }

        await Assert.ThrowsAsync<InvalidOperationException>(() => transport.ReceiveAsync(4, Wait));
        return said.ToString();
    }

    [Fact]
    public async Task Websocket_readers_get_distinct_messages_after_a_cancelled_wait()
    {
        var send = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var (app, url) = await StartWsServer(async (_, ws) =>
        {
            await send.Task.WaitAsync(Wait);
            await ws.SendAsync("first"u8.ToArray(), WebSocketMessageType.Text, true, CancellationToken.None);
            await ws.SendAsync("last"u8.ToArray(), WebSocketMessageType.Text, true, CancellationToken.None);
            await ws.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "done", CancellationToken.None);
        });
        await using (app)
        {
            await using var transport = new WebSocketTransport();
            await ConnectWs(transport, url);
            using var cancellation = new CancellationTokenSource();
            var cancelled = transport.ReceiveAsync(4, Wait, cancellation.Token);
            cancellation.Cancel();
            await Assert.ThrowsAnyAsync<OperationCanceledException>(() => cancelled);

            var first = transport.ReceiveAsync(4, Wait);
            var next = transport.ReceiveAsync(4, Wait);
            send.SetResult();
            Assert.Equal("first"u8.ToArray(), await first);
            Assert.Equal("last"u8.ToArray(), await next);
            await Assert.ThrowsAsync<TransportClosedException>(() => transport.ReceiveAsync(4, Wait));
        }
    }

    [Fact]
    public async Task Telnet_waits_survive_cancellation_and_partial_reads()
    {
        var (transport, server) = await ConnectTelnet(peer =>
        {
            peer.ReceiveTimeout = (int)Wait.TotalMilliseconds;
            Assert.Equal(1, peer.Receive(new byte[1]));
            peer.Send("abc"u8);
        });
        await using var owned = transport;
        using var cancellation = new CancellationTokenSource();
        var cancelled = transport.ReceiveAsync(1, Wait, cancellation.Token);
        cancellation.Cancel();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => cancelled);
        Assert.Empty(await transport.ReceiveAsync(1, TimeSpan.FromMilliseconds(20)));

        var first = transport.ReceiveAsync(1, Wait);
        var next = transport.ReceiveAsync(1, Wait);
        await transport.SendAsync("x"u8.ToArray());
        await server;
        Assert.Equal("a"u8.ToArray(), await first);
        Assert.Equal("b"u8.ToArray(), await next);
        Assert.Equal("c"u8.ToArray(), await transport.ReceiveAsync(1, Wait));
        await Assert.ThrowsAsync<TransportClosedException>(() => transport.ReceiveAsync(1, Wait));
    }

    [Fact]
    public async Task A_failed_send_leaves_what_telnet_received_before()
    {
        var (transport, server) = await ConnectTelnet(peer => peer.Send("last words"u8));
        await server;

        await TypeUntilItFailsAsync(transport);

        Assert.False(transport.IsConnected());
        await Assert.ThrowsAsync<InvalidOperationException>(() => transport.SendAsync("x"u8.ToArray()));
        Assert.Equal("last words", await RestAsync(transport));
    }

    [Fact]
    public async Task A_failed_send_leaves_what_a_websocket_received_before()
    {
        var (app, url) = await StartWsServer(async (ctx, ws) =>
        {
            await ws.SendAsync("last words"u8.ToArray(), WebSocketMessageType.Text, true, CancellationToken.None);
            await ws.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "done", CancellationToken.None);
        });
        await using (app)
        {
            await using var transport = new WebSocketTransport();
            await ConnectWs(transport, url);

            await TypeUntilItFailsAsync(transport);

            Assert.False(transport.IsConnected());
            await Assert.ThrowsAsync<InvalidOperationException>(() => transport.SendAsync("x"u8.ToArray()));
            Assert.Equal("last words", await RestAsync(transport));
        }
    }

    [Fact]
    public async Task After_a_failed_send_a_disconnect_forgets_the_rest()
    {
        var (transport, server) = await ConnectTelnet(peer => peer.Send("last words"u8));
        await server;
        await TypeUntilItFailsAsync(transport);

        await transport.DisconnectAsync();

        await Assert.ThrowsAsync<InvalidOperationException>(() => transport.ReceiveAsync(4, Wait));
    }

    [Fact]
    public async Task Negotiation_alone_is_neither_output_nor_silence()
    {
        var (transport, server) = await ConnectTelnet(peer =>
        {
            peer.Send([InputFilters.Iac, InputFilters.Do, 1]);
            Thread.Sleep(50);
            peer.Send("hello"u8);
        });
        await using var _ = transport;
        Assert.Equal("hello", Encoding.UTF8.GetString(await transport.ReceiveAsync(4096, Wait)));
        await server;
    }
}
