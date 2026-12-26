//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Microsoft.AspNetCore.Builder;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Options;
using Provide.Uterm.Bridge;
using Provide.Uterm.Cli;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Transports;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

public sealed class WebSocketTransportLivenessTests
{
    [Fact]
    public async Task Both_hosts_expect_a_pong_within_twenty_seconds()
    {
        await using var hostServer = new UtermServer(C100Server.Default(UtermServerConfig.Default(), new TermHub(new TermHubConfig())));
        var server = hostServer.Build();
        await using var proxy = ProxyCommand.Build(new());
        foreach (var host in new[] { server, proxy })
        {
            var settings = host.Services.GetRequiredService<IOptions<WebSocketOptions>>().Value;
            Assert.Equal(TimeSpan.FromSeconds(20), settings.KeepAliveInterval);
            Assert.Equal(TimeSpan.FromSeconds(20), settings.KeepAliveTimeout);
        }
    }

    [Fact]
    public async Task A_transport_that_gets_no_pong_ends_the_read()
    {
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var observed = new TaskCompletionSource<WebSocketCloseStatus?>(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var server = await LoopbackWsServer.StartAsync(async (socket, context) =>
        {
            await done.Task;
            try
            {
                var reply = await socket.ReceiveAsync(new byte[16], context.RequestAborted);
                observed.TrySetResult(reply.CloseStatus);
            }
            catch (Exception error) when (error is WebSocketException or OperationCanceledException)
            {
                observed.TrySetResult(socket.CloseStatus);
            }
        });
        try
        {
            await using var transport = new WebSocketTransport();
            var shortWait = TimeSpan.FromMilliseconds(150);
            var options = new WsOptions { Url = server.Url, PingInterval = shortWait, PingTimeout = shortWait, CloseTimeout = shortWait };
            await transport.ConnectAsync("", 0, new ConnectOptions { Ws = options });
            var ended = await Assert.ThrowsAsync<TransportClosedException>(() => transport.ReceiveAsync(16, TimeSpan.FromSeconds(5)));
            Assert.Equal(new TransportClose(CloseInitiator.Local, 1011, "keepalive ping timeout"), ended.Close);
            Assert.False(transport.IsConnected());
        }
        finally
        {
            done.SetResult();
        }

        Assert.Null(await observed.Task.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task A_worker_hears_a_close_even_when_it_only_sends()
    {
        await using var server = await LoopbackWsServer.StartAsync((socket, context) =>
            socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "bye", context.RequestAborted));
        await using var link = new TermBridge();
        await link.ConnectAsync(new Uri(server.Url));
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(2));
        while (link.IsConnected) await Task.Delay(10, limit.Token);
    }
}
