//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using Microsoft.AspNetCore.Builder;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Options;
using Provide.Uterm.Bridge;
using Provide.Uterm.Cli;
using Provide.Uterm.Hub;
using Provide.Uterm.Manager;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Transports;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

public sealed class WebSocketTransportLivenessTests
{
    [Fact]
    public async Task The_manager_requires_a_pong_from_idle_viewers()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 })) { Getenv = _ => null };
        var original = server.WriteResponse;
        WebSocketOptions? configured = null;
        server.WriteResponse = (context, status, body) =>
        {
            configured = context.RequestServices.GetRequiredService<IOptions<WebSocketOptions>>().Value;
            return original(context, status, body);
        };
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var response = await http.GetAsync("/health");
        response.EnsureSuccessStatusCode();
        Assert.NotNull(configured);
        Assert.Equal(TimeSpan.FromSeconds(20), configured.KeepAliveInterval);
        Assert.Equal(TimeSpan.FromSeconds(20), configured.KeepAliveTimeout);

        // Shorten the same Kestrel middleware options before either upgrade.
        configured.KeepAliveInterval = TimeSpan.FromMilliseconds(200);
        configured.KeepAliveTimeout = TimeSpan.FromSeconds(1);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var ct = limit.Token;
        var target = new UriBuilder(server.BaseAddress!) { Scheme = "ws", Path = "/ws/mcp-client" }.Uri;
        using var healthy = new ClientWebSocket();
        using var silent = new ClientWebSocket();
        using var disconnected = new ClientWebSocket();
        await healthy.ConnectAsync(target, ct);
        var read = healthy.ReceiveAsync(new ArraySegment<byte>(new byte[16]), ct);
        await WaitForClients(1);
        await silent.ConnectAsync(target, ct);
        await WaitForClients(2);
        // Only the client with an active receive loop can reply to pings.
        await WaitForClients(1);
        Assert.False(read.IsCompleted);
        await healthy.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "done", ct);
        Assert.Equal(WebSocketCloseStatus.NormalClosure, (await read).CloseStatus);
        await WaitForClients(0);

        await disconnected.ConnectAsync(target, ct);
        await WaitForClients(1);
        disconnected.Abort();
        await WaitForClients(0);

        async Task WaitForClients(int count)
        {
            while (Volatile.Read(ref server.Manager.Clients) != count) await Task.Delay(10, ct);
        }
    }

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

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_missed_pong_closes_the_stream_without_a_wire_status(bool server)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(8));
        var ct = limit.Token;
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        using var peer = new TcpClient();
        await peer.ConnectAsync((IPEndPoint)listener.LocalEndpoint, ct);
        using var local = await listener.AcceptTcpClientAsync(ct);
        using var socket = WebSocket.CreateFromStream(local.GetStream(), new WebSocketCreationOptions
        {
            IsServer = server,
            KeepAliveInterval = TimeSpan.FromMilliseconds(100),
            KeepAliveTimeout = TimeSpan.FromMilliseconds(350),
        });

        // Read the wire directly. A WebSocket peer would answer PING automatically.
        var reading = socket.ReceiveAsync(new ArraySegment<byte>(new byte[16]), ct);
        var stream = peer.GetStream();
        var header = new byte[2];
        await stream.ReadExactlyAsync(header, ct);
        Assert.Equal(0x89, header[0]);
        Assert.Equal(!server, (header[1] & 0x80) != 0);
        var payload = header[1] & 0x7f;
        await stream.ReadExactlyAsync(new byte[payload + (server ? 0 : 4)], ct);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => reading);
        Assert.Equal(WebSocketState.Aborted, socket.State);
        Assert.Equal(0, await stream.ReadAsync(header, ct));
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
