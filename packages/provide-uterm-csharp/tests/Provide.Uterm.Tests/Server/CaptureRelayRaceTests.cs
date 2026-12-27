//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Cli;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

public sealed class CaptureRelayRaceTests
{
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_delayed_tunnel_cannot_attach_to_the_next_holder_of_the_same_id(bool handshaking)
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var ct = limit.Token;
        var pending = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var resume = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var disconnected = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var desk = await TunnelDesk.OpenAsync();
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.ConfigureKestrel(server => server.Listen(IPAddress.Loopback, 0));
        await using var relay = builder.Build();
        relay.MapPost("/api/pam-events", () => Results.Ok());
        relay.MapPost("/api/tunnels", async () =>
        {
            if (!handshaking)
            {
                pending.TrySetResult();
                await resume.Task.WaitAsync(ct);
            }
            var endpoint = handshaking ? relay.Urls.Single() : desk.Url;
            return Results.Json(new
            {
                ws_endpoint = endpoint.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1",
                worker_token = "synthetic",
            });
        });
        relay.MapGet("/tunnel/t-1", async (HttpContext context) =>
        {
            using var watching = context.RequestAborted.Register(() => disconnected.TrySetResult());
            pending.TrySetResult();
            await Task.WhenAny(disconnected.Task, resume.Task).WaitAsync(ct);
            return Results.StatusCode(503);
        });
        await relay.StartAsync(ct);
        var dir = Directory.CreateTempSubdirectory("pam-");
        try
        {
            await using var local = await C100Server.StartAsync(new() { Configure = cfg =>
            {
                cfg.Sessions.Clear();
                cfg.Pam.Mode = "capture";
                cfg.Pam.CaptureSocketDir = dir.FullName;
                cfg.Pam.RelayUrl = relay.Urls.Single();
                cfg.Pam.RelayToken = "synthetic";
            } });
            var path = Path.Combine(dir.FullName, "uterm-cap-4242.sock");
            var login = new PamEvent("open", "ada", "pts/3", 4242, "capture", path, 123);
            var adoption = local.Server.AdoptAsync([(4242, login)], _ => 123);
            await pending.Task.WaitAsync(ct);
            var id = Assert.Single(local.Deps.Registry.ListWithDefinitions()).Definition!.SessionId;
            await local.Server.ReapLoginsAsync(_ => null);
            Assert.Empty(local.Deps.Registry.ListWithDefinitions());
            if (handshaking) await disconnected.Task.WaitAsync(ct);
            local.Deps.Registry.Upsert(new() { SessionId = id, ConnectorType = "shell", DisplayName = "replacement" });
            resume.TrySetResult();
            await adoption.WaitAsync(ct);
            Assert.Empty(desk.Sockets);
        }
        finally
        {
            resume.TrySetResult();
            dir.Delete(true);
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_stalled_relay_recovers_lost_output_but_never_drops_control_silently(bool control)
    {
        const string id = "pam-ada-tty";
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var ct = limit.Token;
        var clock = new ManualClock();
        var slow = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var hub = new TermHub(new()
        {
            Clock = clock,
            OnLog = (_, message) => { if (message == "pam_tunnel_slow") slow.TrySetResult(); },
        });
        var worker = new WatchingWorker();
        Assert.True(await hub.Conn.RegisterWorkerAsync(id, worker));
        await using var desk = await TunnelDesk.OpenAsync();
        var url = desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1";
        await using var tunnel = new Provide.Uterm.TunnelClient.Client(url);
        using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
        await socket.ConnectAsync(IPAddress.Loopback, new Uri(desk.Url).Port, ct);
        using var stream = new PausedWrites(socket);
        using var http = new HttpMessageInvoker(new SocketsHttpHandler
        {
            UseProxy = false,
            ConnectCallback = (_, _) => ValueTask.FromResult<Stream>(stream),
        });
        var bridge = new UtermServer.PamBridge(id, hub, tunnel, false, ct);
        try
        {
            await bridge.StartAsync(http, ct);
            var peer = await desk.Opened.WaitAsync(ct);
            await worker.First.Task.WaitAsync(ct);
            clock.SetMonotonic(clock.Monotonic() + 10);
            stream.Paused = true;
            var first = bridge.SendTextAsync("start", ct);
            await stream.Blocked.Task.WaitAsync(ct);
            // Only the outbox sees this frame. Output can be reconstructed, control cannot.
            var overflow = new string('z', WaitingFrames<string>.MaxChars + 1);
            await bridge.SendTextAsync(control ? "\u0010\u0002" + overflow : overflow, ct);
            stream.Resume.TrySetResult();
            await first;
            if (control)
            {
                await slow.Task.WaitAsync(ct);
                while (bridge.IsActive) await Task.Delay(5, ct);
            }
            else
            {
                await worker.Again.Task.WaitAsync(ct);
                await bridge.SendTextAsync("end", ct);
                await peer.UntilAsync(far => far.Said(1) == "startend");
                Assert.True(bridge.IsActive);
                Assert.False(slow.Task.IsCompleted);
            }
        }
        finally
        {
            stream.Resume.TrySetResult();
            await bridge.StopAsync();
            hub.Conn.DeregisterWorker(id, worker);
        }
    }

    private sealed class WatchingWorker : IWorkerWs
    {
        internal TaskCompletionSource First { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        internal TaskCompletionSource Again { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            if (payload.Contains("snapshot_req", StringComparison.Ordinal) && !First.TrySetResult()) Again.TrySetResult();
            return Task.CompletedTask;
        }
    }

    private sealed class PausedWrites(Socket socket) : NetworkStream(socket, ownsSocket: true)
    {
        internal volatile bool Paused;
        internal TaskCompletionSource Blocked { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        internal TaskCompletionSource Resume { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public override async ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (Paused)
            {
                Blocked.TrySetResult();
                await Resume.Task.WaitAsync(cancellationToken);
            }
            await base.WriteAsync(buffer, cancellationToken);
        }
    }
}
