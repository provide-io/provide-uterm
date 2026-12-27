//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Vnc;

/// <summary>Who gets the screen of a console, testdata/vncdoor_golden.json.</summary>
public sealed class VncDoorTests
{
    private const string Corpus = "vncdoor_golden.json";
    private const string Lease = "00000000-0000-0000-0000-0000000000ab";

    /// <summary>What the console's socket answers: the status of a handshake that is refused, or the code and reason it is closed with.</summary>
    internal static async Task<(int Code, string? Reason)> KnockAsync(string baseUrl, string path, params (string Name, string Value)[] headers)
    {
        using var viewer = new ClientWebSocket();
        viewer.Options.CollectHttpResponseDetails = true;
        foreach (var (name, value) in headers) viewer.Options.SetRequestHeader(name, value);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        try
        {
            await viewer.ConnectAsync(new Uri("ws" + baseUrl[4..] + path), limit.Token);
        }
        catch (WebSocketException) when (viewer.HttpStatusCode != 0)
        {
            return ((int)viewer.HttpStatusCode, null);
        }

        var end = await viewer.ReceiveAsync(new byte[1024], limit.Token);
        Assert.Equal(WebSocketMessageType.Close, end.MessageType);
        if (viewer.State == WebSocketState.CloseReceived)
            await viewer.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", limit.Token);
        return ((int)end.CloseStatus!, end.CloseStatusDescription);
    }

    [Fact]
    public async Task A_console_refusal_allows_the_viewer_time_to_acknowledge_the_close()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var ct = limit.Token;
        await using var server = await C100Server.StartAsync(new() { Configure = cfg => cfg.Sessions[^1].AutoStart = false });
        server.Hub.Conn.RegisterWorker(C100Server.Session, new SilentWorker());
        using var viewer = new ClientWebSocket();
        viewer.Options.SetRequestHeader("Authorization", "Bearer " + server.AdminToken);
        var url = new Uri($"ws{server.BaseUrl[4..]}/worker/{C100Server.Session}/hijack/{Lease}/gui/vnc");
        await viewer.ConnectAsync(url, ct);
        var end = await viewer.ReceiveAsync(new byte[1024], ct);
        Assert.Equal(WebSocketCloseStatus.PolicyViolation, end.CloseStatus);
        Assert.Equal("invalid or expired hijack session", end.CloseStatusDescription);
        // A busy viewer may take longer than the short write timeout to process
        // the HTTP upgrade and the immediately following close frame.
        await Task.Delay(TimeSpan.FromMilliseconds(500), ct);
        var visit = Assert.Single(server.Server.OpenVisits.Of(C100Server.Session), item => item.Door == Door.Console);
        await viewer.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", ct);
        while (!visit.Over.IsCancellationRequested) await Task.Delay(5, ct);
    }

    private sealed class SilentWorker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    /// <summary>A policy service that answers for each action, no to one that is not listed; or cannot be reached.</summary>
    private sealed class PolicyService(JsonElement answers) : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            if (answers.ValueKind == JsonValueKind.String) throw new HttpRequestException("no such service");
            using var asked = JsonDocument.Parse(await request.Content!.ReadAsStringAsync(ct));
            var allow = answers.TryGetProperty(asked.RootElement.GetProperty("action").GetString()!, out var answer) && answer.GetBoolean();
            return new(HttpStatusCode.OK) { Content = new StringContent(allow ? """{"allow": true}""" : """{"allow": false}""") };
        }
    }

    private static async Task<C100Server> ServerAsync(JsonElement row, HttpClient service)
    {
        var policy = row.GetProperty("policy").ValueKind == JsonValueKind.Null
            ? null : new AuthorizationService(new WebhookAuthorizationProvider("http://192.0.2.1/", "", 2, service));
        var server = await C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Sessions.Clear();
                if (!row.GetProperty("session").GetBoolean()) return;
                config.Sessions.Add(new SessionDefinition
                {
                    SessionId = "s1", ConnectorType = "shell", AutoStart = false, Owner = "alice", Visibility = "private", TenantId = Text(row, "session_tenant"),
                });
            },
            Deps = (config, hub) => C100Server.Default(config, hub, tunnels: new MemoryTunnelStore(), authz: policy),
        });
        server.Deps.TunnelStore!.PutToken("s1", new TokenRecord
        {
            ShareTokenHash = TunnelTokens.HashToken("share"), ControlTokenHash = TunnelTokens.HashToken("control"), ExpiresAt = double.MaxValue,
        });
        await server.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new Provide.Uterm.Server.GraphicalTargetDefinition
        {
            TargetId = "gt-mem", TenantId = "acme", Protocol = "memory", Width = 2, Height = 2,
        });
        server.Hub.Conn.RegisterWorker("s1", new SilentWorker());
        if (Text(row, "lease") is var lease and not "none")
        {
            var now = server.Hub.Clock.Monotonic();
            server.Hub.Registry.Get("s1")!.HijackSession = new HijackSession
            {
                HijackId = Lease, Owner = "page", AcquiredBy = Text(row, "lease_of") is { } holder ? Principal.IdentityIn(Text(row, "lease_tenant"), holder) : null, AcquiredAt = now - 120,
                LeaseExpiresAt = now + (lease == "live" ? 600 : -60), LastHeartbeat = now - 60,
            };
        }

        return server;
    }

    [Fact]
    public async Task The_screen_is_for_whoever_may_attach_to_it_and_holds_the_lease()
    {
        foreach (var row in Rows(Corpus, "cases", 52))
        {
            using var service = new HttpClient(new PolicyService(row.GetProperty("policy")));
            await using var server = await ServerAsync(row, service);
            var dialled = false;
            server.Server.HumanVncUpstreamFactory = _ =>
            {
                dialled = true;
                throw new IOException("the console cannot be reached");
            };
            var headers = new List<(string Name, string Value)>();
            if (row.GetProperty("who") is { ValueKind: JsonValueKind.Object } who)
            {
                var scopes = string.Join(' ', who.GetProperty("scopes").EnumerateArray());
                var token = server.TokenWith(Text(who, "subject")!, "acme", [Text(who, "role")!], scopes.Length == 0 ? null : scopes);
                headers.Add(("Authorization", "Bearer " + token));
            }

            if (Text(row, "link") is { } link) headers.Add(("Cookie", "uterm_tunnel_s1=" + link));

            var end = await KnockAsync(server.BaseUrl, $"/worker/s1/hijack/{Lease}/gui/vnc?target_id=gt-mem", [.. headers]);

            using var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
            foreach (var (name, value) in headers) http.DefaultRequestHeaders.Add(name, value);
            var (attach, _) = await SendAsync(http, "POST", "/worker/s1/gui/attach", """{"target_id": "gt-mem"}""");
            var close = row.GetProperty("close");
            Assert.Equal(
                (row.GetRawText(), (close[0].GetInt32(), close[1].GetString()), row.GetProperty("dialled").GetBoolean(), row.GetProperty("attach").GetInt32()),
                (row.GetRawText(), end, dialled, attach));
        }
    }
}
