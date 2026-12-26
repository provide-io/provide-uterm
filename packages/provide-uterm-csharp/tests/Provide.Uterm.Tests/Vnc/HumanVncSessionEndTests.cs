//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using Provide.Uterm.Client;
using Provide.Uterm.Gui;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Vnc;

/// <summary>
/// A session's end closes its graphical consoles: the one attached for the REST routes and
/// every open page. The next session under the id must find neither.
/// </summary>
public sealed class HumanVncSessionEndTests
{
    private const string Corpus = "guiroutes_golden.json";
    private const string Worker = "w1";
    private const string Lease = "11111111-1111-4111-8111-111111111111";

    private sealed class Console : IGraphicalSession, IAsyncDisposable
    {
        public bool Open { get; private set; } = true;

        public RgbaImage Screenshot() => new(1, 1);

        public void InjectPointer(int x, int y, byte buttonMask)
        {
        }

        public void InjectKey(uint keySym, bool down)
        {
        }

        public ValueTask DisposeAsync()
        {
            Open = false;
            return ValueTask.CompletedTask;
        }
    }

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    [Fact]
    public async Task What_is_left_of_the_consoles_is_what_python_leaves()
    {
        foreach (var row in Rows(Corpus, "ends", 8))
        {
            var hub = new TermHub(new TermHubConfig());
            var (worker, browser) = (new Silent(), new Silent());
            var there = row.GetProperty("there").EnumerateArray().Select(one => one.GetString()).ToList();
            if (there.Contains("worker")) hub.Conn.RegisterWorker(Worker, worker);
            if (there.Contains("browser")) hub.Conn.RegisterBrowser(Worker, browser, "admin");
            if (there.Contains("lease"))
            {
                Assert.True((await hub.TryAcquireRestHijackAsync(Worker, "a", 60, Lease, hub.Clock.Monotonic(), acquiredBy: "u1")).Ok);
            }

            var console = new Console();
            using var page = hub.Registry.WatchSession(Worker);
            Assert.True(hub.Registry.Attach(page, console));
            switch (Text(row, "event"))
            {
                case "session deleted":
                    hub.Registry.EndSession(Worker);
                    break;
                case "worker gone":
                    hub.Conn.DeregisterWorker(Worker, worker);
                    hub.Router.PruneIfIdle(Worker);
                    break;
                case "browser gone":
                    hub.Conn.CleanupBrowser(Worker, browser);
                    break;
                case "lease released":
                    await hub.ReleaseRestHijackAsync(Worker, Lease);
                    break;
                default:
                    Assert.True(hub.Registry.Attach(page, new MemoryGraphicalSession()));
                    break;
            }

            Assert.Equal(
                (Text(row, "name"), row.GetProperty("console_open").GetBoolean(), row.GetProperty("attached_afterwards").GetBoolean(), row.GetProperty("page_open").GetBoolean()),
                (Text(row, "name"), console.Open, hub.Registry.Get(Worker)?.GraphicalSession is not null, !page.Ended.IsCancellationRequested));
        }
    }

    private static async Task<(C100Server Server, string Token)> StartAsync(string endpoint)
    {
        const string tenant = "acme";
        var server = await C100Server.StartAsync(new() { Configure = config => (config.Sessions[^1].AutoStart, config.Sessions[^1].TenantId) = (false, tenant) });
        server.Hub.Conn.RegisterWorker(C100Server.Session, new Silent());
        Assert.True(GraphicalTargetScope.TryForTenant(tenant, out var scope));
        await server.Deps.GraphicalTargets.CreateAsync(scope, new GraphicalTargetDefinition
        {
            TargetId = "lab", TenantId = tenant, DisplayName = "lab", Protocol = "rfb", Endpoint = endpoint, CreatedBy = "test", UpdatedBy = "test",
        });
        return (server, server.TokenFor("admin", tenant, "admin"));
    }

    [Fact]
    public async Task A_session_deleted_while_its_console_is_dialled_gets_none()
    {
        var expected = Golden(Corpus, "deleted_while_dialled");
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var (server, token) = await StartAsync(listener.LocalEndpoint.ToString()!);
        await using (server)
        {
            using var http = server.Http(token);
            TcpClient? dialled = null;
            var dial = server.Server.RfbDialer;
            server.Server.RfbDialer = async (addresses, port, stop) =>
            {
                using var gone = await http.DeleteAsync(new Uri($"/api/sessions/{C100Server.Session}", UriKind.Relative), stop);
                Assert.True(gone.IsSuccessStatusCode);
                return dialled = await dial(addresses, port, stop);
            };
            var console = Task.Run(() => GreetAsync(listener));
            using var answer = await http.PostAsync(
                new Uri($"/worker/{C100Server.Session}/gui/attach", UriKind.Relative), C100Server.Json(new { target_id = "lab" }));
            Assert.Equal(expected.GetProperty("status").GetInt32(), (int)answer.StatusCode);
            Assert.Equal(Text(expected.GetProperty("response"), "error"), Text(await C100Server.ReadJsonAsync(answer), "error"));
            Assert.Null(server.Hub.Registry.Get(C100Server.Session)?.GraphicalSession);
            using var peer = await console.WaitAsync(TimeSpan.FromSeconds(20));
            await EndAsync(peer);
            Assert.NotNull(dialled);
        }
    }

    /// <summary>The server's half of an RFB 3.8 handshake without a login, for a screen of one pixel.</summary>
    private static async Task<TcpClient> GreetAsync(TcpListener listener)
    {
        var peer = await listener.AcceptTcpClientAsync();
        var stream = peer.GetStream();
        await stream.WriteAsync("RFB 003.008\n"u8.ToArray());
        await stream.ReadExactlyAsync(new byte[12]);
        await stream.WriteAsync((byte[])[1, 1]);
        await stream.ReadExactlyAsync(new byte[1]);
        await stream.WriteAsync((byte[])[0, 0, 0, 0]);
        await stream.ReadExactlyAsync(new byte[1]);
        await stream.WriteAsync((byte[])[0, 1, 0, 1, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
        return peer;
    }

    /// <summary>Whatever else it is sent, the console sees the end of the connection.</summary>
    private static async Task EndAsync(TcpClient peer)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        try
        {
            while (await peer.GetStream().ReadAsync(new byte[1024], limit.Token) > 0)
            {
            }
        }
        catch (IOException)
        {
            // Reset, which is an end too.
        }
    }

    [Fact]
    public async Task An_open_page_ends_with_its_session()
    {
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var (server, token) = await StartAsync(listener.LocalEndpoint.ToString()!);
        await using (server)
        {
            using var client = HijackClient.WithBearer(server.BaseUrl, token);
            var lease = (string)(await client.AcquireAsync(C100Server.Session, owner: "me", leaseS: 60))["hijack_id"]!;
            using var page = new ClientWebSocket();
            page.Options.SetRequestHeader("Authorization", "Bearer " + token);
            await page.ConnectAsync(
                new Uri($"ws{server.BaseUrl[4..]}/worker/{C100Server.Session}/hijack/{lease}/gui/vnc?target_id=lab"), CancellationToken.None);
            using var peer = await listener.AcceptTcpClientAsync();
            var reading = page.ReceiveAsync(new byte[1024], CancellationToken.None);

            using var http = server.Http(token);
            using var gone = await http.DeleteAsync(new Uri($"/api/sessions/{C100Server.Session}", UriKind.Relative));
            Assert.True(gone.IsSuccessStatusCode);

            var end = await reading.WaitAsync(TimeSpan.FromSeconds(20));
            Assert.Equal((WebSocketCloseStatus.NormalClosure, "session ended"), (end.CloseStatus, end.CloseStatusDescription));
            await EndAsync(peer);
        }
    }
}
