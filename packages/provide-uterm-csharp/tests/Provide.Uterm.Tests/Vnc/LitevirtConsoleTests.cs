//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Net;
using System.Net.WebSockets;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Server.Kestrel.Core;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Vnc;

public sealed class LitevirtConsoleTests
{
    [Fact]
    public void Plaintext_requires_every_checked_address_to_be_local()
    {
        Assert.True(Provide.Uterm.Vnc.LitevirtStream.PlainAllowed([IPAddress.IPv6Loopback, IPAddress.Loopback.MapToIPv6()]));
        Assert.False(Provide.Uterm.Vnc.LitevirtStream.PlainAllowed([]));
        Assert.False(Provide.Uterm.Vnc.LitevirtStream.PlainAllowed([IPAddress.Loopback, IPAddress.Parse("192.0.2.1")]));
    }

    [Theory]
    [InlineData(null)]
    [InlineData("true")]
    public async Task Only_a_boolean_can_allow_plaintext(string? flag)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
        {
            cfg.Sessions[^1].TenantId = "acme";
            cfg.Security.BlockPrivateConnectorTargets = false;
        } });
        await world.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new GraphicalTargetDefinition
        {
            TargetId = "vm", TenantId = "acme", Protocol = "litevirt", Endpoint = listener.LocalEndpoint.ToString(),
            Config = new() { ["insecure_no_tls"] = flag, ["tls_insecure"] = true },
        });
        using var http = world.Http(world.TokenFor("admin", "acme", "admin"));
        var attach = http.PostAsync($"/worker/{C100Server.Session}/gui/attach", C100Server.Json(new { target_id = "vm" }), limit.Token);
        using (var peer = await listener.AcceptTcpClientAsync(limit.Token))
        {
            var header = new byte[3];
            await peer.GetStream().ReadExactlyAsync(header, limit.Token);
            Assert.Equal(22, header[0]); // TLS handshake record
            Assert.Equal(3, header[1]);
        }

        using var refused = await attach;
        Assert.Equal(HttpStatusCode.BadGateway, refused.StatusCode);
    }

    // A real HTTP/2 peer. Decode the wire independently of the client library.
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Both_console_doors_speak_ProxyVNC(bool human)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var ct = limit.Token;
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.ConfigureKestrel(k => k.Listen(IPAddress.Loopback, 0, o => o.Protocols = HttpProtocols.Http2));
        await using var peer = builder.Build();
        var hello = new TaskCompletionSource<(string, string)>(TaskCreationOptions.RunContinuationsAsynchronously);
        peer.MapPost("/litevirt.v1.LiteVirt/ProxyVNC", async context =>
        {
            var response = context.Response;
            response.ContentType = "application/grpc";
            async Task Say(byte[] data)
            {
                var message = new byte[data.Length + 7];
                BinaryPrimitives.WriteInt32BigEndian(message.AsSpan(1), data.Length + 2);
                message[5] = 10;
                message[6] = (byte)data.Length;
                data.CopyTo(message, 7);
                await response.Body.WriteAsync(message, ct);
                await response.Body.FlushAsync(ct);
            }
            await Say("RFB 003."u8.ToArray());
            await Say("008\n"u8.ToArray());
            var first = new byte[19];
            await context.Request.Body.ReadExactlyAsync(first, ct);
            hello.TrySetResult((context.Request.Headers["x-vm-name"].ToString(), Convert.ToHexString(first)));
            if (!human)
            {
                var handshake = new byte[30];
                handshake[0] = handshake[1] = 1;
                handshake[7] = handshake[9] = 8;
                await Say(handshake);
            }
            await context.Request.Body.CopyToAsync(Stream.Null, ct);
        });
        await peer.StartAsync(ct);
        var endpoint = new Uri(peer.Urls.Single()).Authority;
        await using var world = await C100Server.StartAsync(new() { Configure = cfg =>
        {
            cfg.Sessions[^1].TenantId = "acme";
            cfg.Security.BlockPrivateConnectorTargets = false;
        } });
        await world.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new GraphicalTargetDefinition
        {
            TargetId = "vm", TenantId = "acme", Protocol = "litevirt", Endpoint = endpoint,
            Config = new() { ["insecure_no_tls"] = JsonSerializer.SerializeToElement(true), ["vm_name"] = JsonSerializer.SerializeToElement("machine") },
        });
        var id = C100Server.Session;
        var token = world.TokenFor("admin", "acme", "admin");
        if (human)
        {
            var lease = Guid.NewGuid().ToString();
            world.Hub.Router.SetInputMode(id, "hijack");
            var (ok, why) = await world.Hub.TryAcquireRestHijackAsync(id, "op", 60, lease, world.Hub.Clock.Monotonic(), acquiredBy: "acme/admin");
            Assert.True(ok, why);
            using var ws = new ClientWebSocket();
            ws.Options.SetRequestHeader("Authorization", "Bearer " + token);
            await ws.ConnectAsync(new Uri($"ws{world.BaseUrl[4..]}/worker/{id}/hijack/{lease}/gui/vnc?target_id=vm"), ct);
            var greeting = new byte[12];
            for (var n = 0; n < greeting.Length;)
            {
                var read = await ws.ReceiveAsync(greeting.AsMemory(n), ct);
                Assert.Equal(WebSocketMessageType.Binary, read.MessageType);
                n += read.Count;
            }
            Assert.Equal("RFB 003.008\n", Encoding.ASCII.GetString(greeting));
            await ws.SendAsync(greeting, WebSocketMessageType.Binary, true, ct);
            await hello.Task.WaitAsync(ct);
            await ws.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, null, ct);
        }
        else
        {
            using var http = world.Http(token);
            using var attached = await http.PostAsync($"/worker/{id}/gui/attach", C100Server.Json(new { target_id = "vm" }), ct);
            Assert.Equal(HttpStatusCode.OK, attached.StatusCode);
        }
        Assert.Equal(("machine", "000000000E0A0C524642203030332E3030380A"), await hello.Task.WaitAsync(ct));
    }

    [Fact]
    public async Task Console_stream_is_sequential_and_preserves_the_unread_tail()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var ct = limit.Token;
        var builder = WebApplication.CreateSlimBuilder();
        builder.WebHost.ConfigureKestrel(k => k.Listen(IPAddress.Loopback, 0, o => o.Protocols = HttpProtocols.Http2));
        await using var peer = builder.Build();
        var received = new TaskCompletionSource<byte[]>(TaskCreationOptions.RunContinuationsAsynchronously);
        peer.MapPost("/litevirt.v1.LiteVirt/ProxyVNC", async ctx =>
        {
            ctx.Response.ContentType = "application/grpc";
            await ctx.Response.Body.WriteAsync(new byte[] { 0, 0, 0, 0, 5, 10, 3, 1, 2, 3 }, ct);
            await ctx.Response.Body.FlushAsync(ct);
            var request = new byte[10];
            await ctx.Request.Body.ReadExactlyAsync(request, ct);
            received.TrySetResult(request);
        });
        await peer.StartAsync(ct);
        var port = new Uri(peer.Urls.Single()).Port;
        using var stream = await Provide.Uterm.Vnc.LitevirtStream.OpenAsync("localhost", port, [IPAddress.Loopback], true, "guest",
            async (addrs, target, token) =>
            {
                var tcp = new TcpClient();
                await tcp.ConnectAsync(addrs, target, token);
                return tcp;
            }, ct);
        Assert.True(stream.CanRead);
        Assert.True(stream.CanWrite);
        Assert.False(stream.CanSeek);
        Assert.Throws<NotSupportedException>(() => stream.Length);
        Assert.Throws<NotSupportedException>(() => stream.Position);
        Assert.Throws<NotSupportedException>(() => stream.Position = 0);
        Assert.Throws<NotSupportedException>(() => stream.Seek(0, SeekOrigin.Begin));
        Assert.Throws<NotSupportedException>(() => stream.SetLength(1));
        var data = new byte[4];
        Assert.Equal(0, await stream.ReadAsync(data, 1, 0, ct));
        Assert.Equal(1, await stream.ReadAsync(data, 1, 1, ct));
        Assert.Equal(2, stream.Read(data, 2, 2));
        Assert.Equal(new byte[] { 0, 1, 2, 3 }, data);
        await stream.WriteAsync(data, 1, 3, ct);
        stream.Flush();
        Assert.Equal(new byte[] { 0, 0, 0, 0, 5, 10, 3, 1, 2, 3 }, await received.Task.WaitAsync(ct));
    }

    [Fact]
    public async Task Dial_without_a_stream_is_closed_on_failure()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var failed = new TcpClient();
        await Assert.ThrowsAnyAsync<Exception>(() => Provide.Uterm.Vnc.LitevirtStream.OpenAsync("localhost", 80,
            [IPAddress.Loopback], true, "guest", (_, _, _) => Task.FromResult(failed), limit.Token));
        Assert.Throws<ObjectDisposedException>(() => failed.GetStream());
    }
}
