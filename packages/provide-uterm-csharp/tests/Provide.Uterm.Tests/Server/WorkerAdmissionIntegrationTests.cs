//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public sealed class WorkerAdmissionIntegrationTests
{
    [Theory]
    [InlineData("/ws/worker/rejected/term")]
    [InlineData("/tunnel/rejected")]
    public async Task InvalidBearerRemainsHttp401BeforeUpgrade(string path)
    {
        var fixture = await BootAtCapacityAsync();
        await using var server = fixture.Server;
        using var http = new HttpClient();
        using var request = new HttpRequestMessage(
            HttpMethod.Get,
            new Uri(fixture.WsBase.Replace("ws://", "http://", StringComparison.Ordinal) + path));
        request.Headers.TryAddWithoutValidation("Connection", "Upgrade");
        request.Headers.TryAddWithoutValidation("Upgrade", "websocket");
        request.Headers.TryAddWithoutValidation("Sec-WebSocket-Version", "13");
        request.Headers.TryAddWithoutValidation("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
        request.Headers.TryAddWithoutValidation("Authorization", "Bearer wrong");

        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        using var response = await http.SendAsync(
            request, HttpCompletionOption.ResponseHeadersRead, timeout.Token);

        Assert.Equal(HttpStatusCode.Unauthorized, response.StatusCode);
    }

    [Theory]
    [InlineData("/ws/worker/rejected/term")]
    [InlineData("/tunnel/rejected")]
    public async Task Endpoint_ClosesWhenWorkerRegistrationIsRefused(string path)
    {
        var fixture = await BootAtCapacityAsync();
        await using var server = fixture.Server;
        using var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization", "Bearer worker-secret");
        await socket.ConnectAsync(new Uri(fixture.WsBase + path), CancellationToken.None);

        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        var result = await socket.ReceiveAsync(new byte[128], timeout.Token);

        Assert.Equal(WebSocketMessageType.Close, result.MessageType);
        Assert.Equal(WebSocketCloseStatus.PolicyViolation, result.CloseStatus);
        Assert.Null(fixture.Hub.Registry.Get("rejected"));
        Assert.True(fixture.Registry.TryGetStatus("rejected", out var status));
        Assert.False(status.Connected);
    }

    /// <summary>A program that builds its own hub gives it a token, or says that none is needed.</summary>
    [Fact]
    public async Task Who_may_register_a_worker()
    {
        foreach (var row in Rows("security_identity_golden.json", "worker_admission", 22))
        {
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Hub = hub =>
                {
                    hub.WorkerToken = Text(row, "hub_token");
                    hub.AllowWorkersWithoutToken = row.GetProperty("allow_workers_without_token").GetBoolean();
                },
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, tunnels: new MemoryTunnelStore()),
            });
            if (Text(row, "tunnel_token") is { } own)
            {
                s.Deps.TunnelStore!.PutToken("w1", new TokenRecord
                {
                    WorkerTokenHash = TunnelTokens.HashToken(own),
                    CreatedAt = s.Hub.Clock.Wall(),
                    ExpiresAt = s.Hub.Clock.Wall() + 60,
                });
            }

            // Each its own worker: the server answers an upgrade before it registers the worker, so the first
            // of two for one worker can take the place of the second while that waits for its answer.
            foreach (var (path, kind) in new[] { ("/ws/worker/w2/term", "worker"), ("/tunnel/w1", "tunnel") })
            {
                var admitted = await UpgradeAsync(s, path, Text(row, "presented")) == HttpStatusCode.SwitchingProtocols;
                Assert.Equal((row.GetRawText(), kind, row.GetProperty(kind).GetBoolean()), (row.GetRawText(), kind, admitted));
            }
        }
    }

    [Fact]
    public async Task A_wrong_worker_token_is_refused_whatever_its_characters()
    {
        await using var s = await C100Server.StartAsync();
        foreach (var row in Rows("security_identity_golden.json", "worker_token_refusals", 6))
        {
            var status = await UpgradeAsync(s, Text(row, "path")!, Text(row, "presented"));
            Assert.Equal((row.GetRawText(), row.GetProperty("status").GetInt32()), (row.GetRawText(), (int)status));
        }
    }

    /// <summary>What the server answers a WebSocket upgrade with; the token goes out as Latin-1.</summary>
    private static async Task<HttpStatusCode> UpgradeAsync(C100Server s, string path, string? token)
    {
        using var http = new HttpClient(new SocketsHttpHandler { RequestHeaderEncodingSelector = (_, _) => Encoding.Latin1 });
        using var request = new HttpRequestMessage(HttpMethod.Get, s.BaseUrl + path);
        request.Headers.TryAddWithoutValidation("Connection", "Upgrade");
        request.Headers.TryAddWithoutValidation("Upgrade", "websocket");
        request.Headers.TryAddWithoutValidation("Sec-WebSocket-Version", "13");
        request.Headers.TryAddWithoutValidation("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
        if (token is not null) request.Headers.TryAddWithoutValidation("Authorization", "Bearer " + token);
        using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
        return response.StatusCode;
    }

    [Fact]
    public async Task ABrowserOnAWorkerNobodyRegisteredLeavesNothingBehind()
    {
        var fixture = await BootAtCapacityAsync();
        await using var server = fixture.Server;
        using var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization", "Bearer " + fixture.BrowserToken);
        await socket.ConnectAsync(new Uri(fixture.WsBase + "/ws/browser/not-configured/term"), CancellationToken.None);

        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var hello = await socket.ReceiveAsync(new byte[128], timeout.Token);
        Assert.Equal(WebSocketMessageType.Text, hello.MessageType);
        Assert.NotNull(fixture.Hub.Registry.Get("not-configured"));

        socket.Abort();
        while (fixture.Hub.Registry.Get("not-configured") is not null)
        {
            await Task.Delay(10, timeout.Token);
        }
    }

    private static async Task<Fixture> BootAtCapacityAsync()
    {
        var port = FreePort();

        var cfg = UtermServerConfig.Default();
        cfg.Server.Host = "127.0.0.1";
        cfg.Server.Port = port;
        cfg.Auth.Mode = "dev_token";
        cfg.Auth.WorkerBearerToken = "worker-secret";
        cfg.Sessions.Add(new SessionDefinition
        {
            SessionId = "rejected",
            DisplayName = "Rejected",
            Visibility = "public",
            AutoStart = false,
        });
        var browserToken = DevIdp.Setup(cfg.Auth, new DevIdp.Options
        {
            TokenPath = Path.Combine(Path.GetTempPath(), "browser-admission-" + Guid.NewGuid().ToString("N")),
            Subject = "admin",
            Roles = ["admin"],
        });
        var clock = new RealClock();
        var hub = new TermHub(new TermHubConfig
        {
            Clock = clock,
            WorkerToken = cfg.Auth.WorkerBearerToken,
            MaxWorkers = 1,
        });
        Assert.True(hub.Conn.RegisterWorker("capacity-holder", new NoopSocket()));
        var registry = new InMemorySessionRegistry(cfg.Sessions);
        var server = new UtermServer(new ServerDeps
        {
            Hub = hub,
            Auth = new LocalIdentityProvider(cfg.Auth, new ApiKeyStore()),
            Authz = new AuthorizationService(),
            Config = cfg,
            Registry = registry,
            Clock = clock,
        });
        server.Build([$"http://127.0.0.1:{port}"]);
        await server.StartAsync();
        return new Fixture(server, hub, registry, $"ws://127.0.0.1:{port}", browserToken);
    }

    private sealed record Fixture(
        UtermServer Server,
        TermHub Hub,
        InMemorySessionRegistry Registry,
        string WsBase,
        string BrowserToken);

    private sealed class NoopSocket : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
            Task.CompletedTask;
    }
}
