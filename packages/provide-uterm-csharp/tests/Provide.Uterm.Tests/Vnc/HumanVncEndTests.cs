//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using Provide.Uterm.Client;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Vnc;

/// <summary>
/// The end of a real connection to a console that is still drawing. What it has sent and
/// nobody read turns a plain close into a reset, and a reset takes with it what was
/// written last: the releases of whatever was still held down.
/// </summary>
public sealed class HumanVncEndTests
{
    private const string Tenant = "acme";
    private static readonly byte[] Handshake = [.. "RFB 003.008\n"u8, 1, 1];
    private static readonly byte[] Typed = [4, 1, 0, 0, 0, 0, 0xFF, 0xE3, 5, 1, 0, 9, 0, 9];
    private static readonly byte[] Released = [4, 0, 0, 0, 0, 0, 0xFF, 0xE3, 5, 0, 0, 9, 0, 9];

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    /// <summary>Draws without a pause, until <paramref name="stop"/> or until nobody takes it.</summary>
    private static async Task<Exception?> DrawAsync(NetworkStream console, CancellationToken stop)
    {
        var picture = new byte[64 * 1024];
        return await Record.ExceptionAsync(async () =>
        {
            while (!stop.IsCancellationRequested) await console.WriteAsync(picture, CancellationToken.None);
        });
    }

    private static async Task ReadAsync(NetworkStream console, List<byte> got, Func<int, bool> until)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var buffer = new byte[4096];
        int count;
        do
        {
            count = await console.ReadAsync(buffer, limit.Token);
            got.AddRange(buffer[..count]);
        }
        while (!until(count));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_console_that_is_drawing_gets_the_releases_and_an_orderly_end(bool endsToo)
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        await using var server = await C100Server.StartAsync(new() { Configure = config => (config.Sessions[^1].AutoStart, config.Sessions[^1].TenantId) = (false, Tenant) });
        server.Server.ConsoleEndTimeout = TimeSpan.FromSeconds(endsToo ? 20 : 3); // time for a busy machine
        server.Hub.Conn.RegisterWorker(C100Server.Session, new Silent());
        Assert.True(GraphicalTargetScope.TryForTenant(Tenant, out var scope));
        await server.Deps.GraphicalTargets.CreateAsync(scope, new GraphicalTargetDefinition
        {
            TargetId = "console", TenantId = Tenant, DisplayName = "console", Protocol = "rfb",
            Endpoint = listener.LocalEndpoint.ToString(), CreatedBy = "test", UpdatedBy = "test",
        });
        var token = server.TokenFor("admin", Tenant, "admin");
        using var client = HijackClient.WithBearer(server.BaseUrl, token);
        var lease = (string)(await client.AcquireAsync(C100Server.Session, owner: "me", leaseS: 60))["hijack_id"]!;
        using var viewer = new ClientWebSocket();
        viewer.Options.SetRequestHeader("Authorization", "Bearer " + token);
        await viewer.ConnectAsync(
            new Uri($"ws{server.BaseUrl[4..]}/worker/{C100Server.Session}/hijack/{lease}/gui/vnc?target_id=console"), CancellationToken.None);
        using var peer = await listener.AcceptTcpClientAsync();
        var console = peer.GetStream();
        using var stop = new CancellationTokenSource();
        var drawing = Task.Run(() => DrawAsync(console, stop.Token));
        var watching = Task.Run(async () =>
        {
            var seen = new byte[64 * 1024];
            while ((await viewer.ReceiveAsync(seen, CancellationToken.None)).MessageType != WebSocketMessageType.Close)
            {
            }
        });

        await viewer.SendAsync((byte[])[.. Handshake, .. Typed], WebSocketMessageType.Binary, true, CancellationToken.None);
        var got = new List<byte>();
        await ReadAsync(console, got, _ => got.Count >= Handshake.Length + Typed.Length);
        await viewer.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
        await watching.WaitAsync(TimeSpan.FromSeconds(20));

        // Busy drawing, it looks at what it was sent only now.
        await Task.Delay(300);
        await ReadAsync(console, got, count => count == 0);
        Assert.Equal([.. Handshake, .. Typed, .. Released], got);

        // Whoever ends the connection too was not cut off; whoever goes on for ever is.
        if (endsToo) await stop.CancelAsync();
        Assert.Equal(!endsToo, await drawing.WaitAsync(TimeSpan.FromSeconds(20)) is IOException);
    }
}
