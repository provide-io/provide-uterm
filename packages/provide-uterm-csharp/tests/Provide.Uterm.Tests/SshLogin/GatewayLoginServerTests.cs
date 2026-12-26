//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.OpenSsl;
using Provide.Uterm.Audit;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.SshLogin;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.SshLogin;

/// <summary>A whole server with SSH gateways: what the corpora leave out of who comes in, and out again.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class GatewayLoginServerTests : IAsyncDisposable
{
    private const string Audience = "https://uterm.example.com";
    private const double Now = 1_800_000_000.0;

    private static readonly JsonElement Keys = Golden("gatewaypass_golden.json", "keys");

    private readonly string _directory = Directory.CreateTempSubdirectory("uterm-gateway-").FullName;
    private readonly ManualClock _clock = new(Now - 10);
    private readonly List<IReadOnlyDictionary<string, object?>> _audited = [];
    private C100Server? _server;
    private SqliteEngine? _engine;

    public async ValueTask DisposeAsync()
    {
        if (_server is not null) await _server.DisposeAsync();
        if (_engine is not null) await _engine.CloseAsync();
        Directory.Delete(_directory, recursive: true);
    }

    private async Task<C100Server> StartAsync(bool gateways = true, bool onDisk = false, Action<UtermServerConfig>? configure = null)
    {
        if (onDisk)
        {
            _engine = new SqliteEngine(Path.Combine(_directory, "db"));
            await _engine.OpenAsync();
            await _engine.MigrateAsync();
        }

        _server = await C100Server.StartAsync(new()
        {
            Clock = _clock,
            Configure = config =>
            {
                config.Server.PublicBaseUrl = Audience;
                config.Sessions[^1].AutoStart = false;
                if (onDisk) config.ControlPlane.Backend = "sqlite";
                if (gateways)
                {
                    config.Auth.Gateways =
                    [
                        new("office", Text(Keys.GetProperty("office"), "public_pem")!), new("branch", Text(Keys.GetProperty("branch"), "public_pem")!, AllowAdmin: true),
                    ];
                }

                configure?.Invoke(config);
            },
            Deps = (config, hub) => C100Server.Default(
                config, hub, clock: _clock, controlPlane: _engine, audit: new AuditTrail { OnAction = fields => { lock (_audited) _audited.Add(fields); } }),
        });
        _clock.SetWall(Now);
        return _server;
    }

    private static string Line(string name)
    {
        byte[] blob = [.. "\0\0\0\vssh-ed25519\0\0\0 "u8, .. SHA256.HashData(Encoding.UTF8.GetBytes(name))];
        return "ssh-ed25519 " + Convert.ToBase64String(blob);
    }

    private static string Fingerprint(string name) => SshPublicKey.Parse(Line(name)).Fingerprint;

    private string Pass(string act, string? sessionId = null, string gateway = "office", string key = "laptop") => GatewayPass.Make(
        (ECPrivateKeyParameters)new PemReader(new StringReader(Text(Keys.GetProperty(gateway), "private_pem")!)).ReadObject(), gateway, Audience, act, Fingerprint(key), "192.0.2.7", _clock.Wall(), sessionId);

    private static async Task<(int Status, string Body)> AskAsync(HttpClient http, string method, string path, object? body = null, params (string Name, string Value)[] headers)
    {
        using var request = new HttpRequestMessage(new HttpMethod(method), new Uri(path, UriKind.Relative));
        if (body is not null) request.Content = C100Server.Json(body);
        foreach (var (name, value) in headers) Assert.True(request.Headers.TryAddWithoutValidation(name, value));
        using var answer = await http.SendAsync(request);
        return ((int)answer.StatusCode, await answer.Content.ReadAsStringAsync());
    }

    private static async Task RegisterAsync(HttpClient person, string name = "laptop") =>
        Assert.Equal(200, (await AskAsync(person, "POST", "/api/ssh-keys", new { public_key = Line(name), name })).Status);

    private async Task<ClientWebSocket> OpenAsync(string gateway = "office")
    {
        var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization", Pass(GatewayPass.ActOpen, C100Server.Session, gateway));
        await socket.ConnectAsync(new Uri($"ws{_server!.BaseUrl[4..]}/ws/browser/{C100Server.Session}/term"), CancellationToken.None);
        Assert.Contains("hello", await C100Server.NextMessageAsync(socket), StringComparison.Ordinal);
        return socket;
    }

    private static async Task<(int Code, string? Reason)> CloseOf(ClientWebSocket socket)
    {
        while (await C100Server.NextMessageAsync(socket) is not null)
        {
            // What was said before.
        }

        return ((int)socket.CloseStatus!, socket.CloseStatusDescription);
    }

    private object?[] Reasons(string action)
    {
        lock (_audited) return [.. _audited.Where(one => action.Equals(one["action"])).Select(one => ((Dictionary<string, object?>)one["detail"]!)["reason"])];
    }

    private const string Refused = """{"detail":"authentication required"}""";
    private const string NotFound = """{"detail":"Not Found"}""";

    [Fact]
    public async Task Without_a_gateway_there_is_nothing_of_it()
    {
        var server = await StartAsync(gateways: false);
        Assert.Null(server.Server.Gateways);
        using var alice = server.Http(server.Token("alice", "operator"));
        foreach (var (method, path) in new[]
        {
            ("GET", "/api/ssh-keys"), ("DELETE", "/api/ssh-keys/x"), ("GET", "/app/ssh-keys"), ("GET", "/api/gateway/sessions"),
        })
        {
            Assert.Equal((404, NotFound), await AskAsync(alice, method, path));
        }

        Assert.DoesNotContain("ssh_keys", await alice.GetStringAsync("/app/"), StringComparison.Ordinal);
    }

    [Theory]
    [InlineData("GET", "/api/sessions")]
    [InlineData("POST", "/api/ssh-keys")]
    [InlineData("GET", "/api/ssh-keys")]
    [InlineData("GET", "/app/ssh-keys")]
    public async Task A_pass_is_good_at_no_other_route(string method, string path)
    {
        var server = await StartAsync();
        using var http = server.Http();
        Assert.Equal((401, Refused), await AskAsync(http, method, path, headers: ("Authorization", Pass(GatewayPass.ActSessions))));

        // Not one word of what was not verified.
        lock (_audited) Assert.Equal("""{"reason":"no_door"}""", JsonSerializer.Serialize(_audited.Single(one => "gateway.refused".Equals(one["action"]))["detail"]));
        Assert.Equal(1, server.Deps.Metrics.GetSnapshot()["auth_failures_http_total"]);
    }

    [Theory]
    [InlineData("/ws/worker/demo/term")]
    [InlineData("/tunnel/demo")]
    [InlineData("/ws/browser/other/term")]
    public async Task A_pass_opens_no_other_socket(string path)
    {
        var server = await StartAsync();
        using var alice = server.Http(server.Token("alice", "operator"));
        await RegisterAsync(alice);
        using var socket = new ClientWebSocket();
        socket.Options.CollectHttpResponseDetails = true;
        socket.Options.SetRequestHeader("Authorization", Pass(GatewayPass.ActOpen, C100Server.Session));
        await Assert.ThrowsAsync<WebSocketException>(() => socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}{path}"), CancellationToken.None));
        Assert.Equal(HttpStatusCode.Unauthorized, socket.HttpStatusCode);
        Assert.Equal(1, server.Deps.Metrics.GetSnapshot()["auth_failures_ws_total"]);
    }

    [Fact]
    public async Task The_doors_are_for_gateways_alone_and_a_public_route_asks_nobody()
    {
        var server = await StartAsync();
        using var root = server.Http(server.AdminToken);
        Assert.Equal((401, Refused), await AskAsync(root, "GET", "/api/gateway/sessions"));
        Assert.Equal((401, Refused), await AskAsync(root, "POST", "/api/gateway/key"));
        using var http = server.Http();
        Assert.Equal(200, (await AskAsync(http, "GET", "/api/health", headers: ("Authorization", Pass(GatewayPass.ActKey)))).Status);
        Assert.Equal((200, """{"known":false}"""), await AskAsync(http, "POST", "/api/gateway/key", headers: ("Authorization", Pass(GatewayPass.ActKey))));
    }

    [Fact]
    public async Task A_gateway_may_ask_a_hundred_times_a_second_and_holds_up_no_other()
    {
        var server = await StartAsync();
        using var http = server.Http();
        for (var asked = 0; asked < GatewayLogins.LookupsPerS; asked++)
        {
            Assert.Equal(200, (await AskAsync(http, "POST", "/api/gateway/key", headers: ("Authorization", Pass(GatewayPass.ActKey)))).Status);
        }

        Assert.Equal(
            (429, """{"detail":"too many requests"}"""), await AskAsync(http, "POST", "/api/gateway/key", headers: ("Authorization", Pass(GatewayPass.ActKey))));
        Assert.Equal(200, (await AskAsync(http, "POST", "/api/gateway/key", headers: ("Authorization", Pass(GatewayPass.ActKey, gateway: "branch")))).Status);
        Assert.Equal(["unknown_key", "rate"], Reasons("gateway.refused").Distinct());
    }

    [Fact]
    public async Task The_shortcut_of_the_browser_tests_is_none_for_a_pass()
    {
        var before = Environment.GetEnvironmentVariable("UTERM_TEST_MODE");
        Environment.SetEnvironmentVariable("UTERM_TEST_MODE", "1");
        try
        {
            var server = await StartAsync();
            using var alice = server.Http(server.Token("alice", "viewer"));
            await RegisterAsync(alice);
            using var socket = new ClientWebSocket();
            socket.Options.SetRequestHeader("Authorization", Pass(GatewayPass.ActOpen, C100Server.Session));
            await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/browser/{C100Server.Session}/term"), CancellationToken.None);
            var hello = new ControlFrameDecoder().Feed((await C100Server.NextMessageAsync(socket))!).OfType<ControlChunk>().First().Control;
            Assert.Equal("viewer", hello["role"]);
        }
        finally
        {
            Environment.SetEnvironmentVariable("UTERM_TEST_MODE", before);
        }
    }

    [Fact]
    public async Task Removing_a_key_ends_its_connections_and_no_others_at_once()
    {
        var server = await StartAsync();
        using var alice = server.Http(server.AdminToken);
        await RegisterAsync(alice);
        await RegisterAsync(alice, "other");
        using var socket = await OpenAsync("branch");
        Assert.Equal(200, (await AskAsync(alice, "DELETE", $"/api/ssh-keys/{Uri.EscapeDataString(Fingerprint("other"))}")).Status);
        Assert.Empty(Reasons("gateway.closed"));
        Assert.Equal(200, (await AskAsync(alice, "DELETE", $"/api/ssh-keys/{Uri.EscapeDataString(Fingerprint("laptop"))}")).Status);
        Assert.Equal((4403, "this SSH key was removed"), await CloseOf(socket));
        Assert.Equal(["unknown_key"], Reasons("gateway.closed"));
    }

    /// <summary>The server itself looks, and not only whoever removes a key.</summary>
    [Fact]
    public async Task A_connection_ends_by_itself_when_its_key_does()
    {
        var server = await StartAsync();
        using var alice = server.Http(server.Token("alice", "operator"));
        await RegisterAsync(alice);
        using var socket = await OpenAsync();
        _clock.SetWall(Now + (30 * 86_400));
        Assert.Equal((4403, "sign in to the web page to use this SSH key again"), await CloseOf(socket));
    }

    [Fact]
    public async Task Keys_that_cannot_be_looked_up_have_not_ended_but_not_for_ever()
    {
        var server = await StartAsync(onDisk: true);
        using var alice = server.Http(server.Token("alice", "operator"));
        await RegisterAsync(alice);
        using var socket = await OpenAsync();

        // The server's own round would count too, on a clock that stands still: that is no matter.
        await _engine!.CloseAsync();
        var logins = server.Server.Gateways!;
        Assert.InRange((await logins.LookAsync()).TotalSeconds, 1, 60);
        _clock.SetMonotonic(299);
        Assert.InRange((await logins.LookAsync()).TotalSeconds, 0.5, 1);
        Assert.Empty(Reasons("gateway.closed"));
        _clock.SetMonotonic(300);
        Assert.Equal(GatewayLogins.RecheckEvery, await logins.LookAsync());
        Assert.Equal((4403, "this SSH key cannot be checked at the moment"), await CloseOf(socket));
        Assert.Equal(["unchecked"], Reasons("gateway.closed"));

        // And whoever signs in meanwhile is let in all the same.
        _clock.SetWall(Now + 61);
        Assert.Equal(200, (await AskAsync(alice, "GET", "/api/sessions")).Status);
    }

    [Fact]
    public async Task A_person_who_is_gone_need_not_be_told()
    {
        var server = await StartAsync();
        using var alice = server.Http(server.Token("alice", "operator"));
        await RegisterAsync(alice);
        using (var socket = await OpenAsync())
        {
            await socket.CloseAsync(WebSocketCloseStatus.NormalClosure, null, CancellationToken.None);
        }

        while (server.Server.OpenVisits.All.Count > 0) await Task.Delay(2);
        Assert.Equal(200, (await AskAsync(alice, "DELETE", $"/api/ssh-keys/{Uri.EscapeDataString(Fingerprint("laptop"))}")).Status);
        Assert.Empty(Reasons("gateway.closed"));
    }

    [Fact]
    public async Task An_api_key_is_no_sign_in()
    {
        var server = await StartAsync();
        var (token, _) = server.Deps.ApiKeys!.CreateForTenant("acme", "alice", StringSet.Of("admin"));
        using var http = server.Http();
        http.DefaultRequestHeaders.Add("X-Api-Key", token);
        var answer = await AskAsync(http, "POST", "/api/ssh-keys", new { public_key = Line("laptop"), name = "laptop" });
        Assert.Equal((403, """{"detail":"sign in yourself to add an SSH key"}"""), answer);
    }

    [Theory]
    [InlineData("?all=yes", 403, """{"detail":"admin role required"}""")]
    [InlineData("?all=0", 200, "[]")]
    [InlineData("?all=some", 422, """{"detail":"all must be true or false"}""")]
    public async Task Whose_keys_are_listed(string query, int status, string body)
    {
        var server = await StartAsync();
        using var alice = server.Http(server.Token("alice", "operator"));
        Assert.Equal((status, body), await AskAsync(alice, "GET", "/api/ssh-keys" + query));
    }

    [Fact]
    public async Task A_fingerprint_with_a_slash_in_it_can_be_removed()
    {
        var server = await StartAsync();
        using var alice = server.Http(server.Token("alice", "operator"));
        var name = Enumerable.Range(0, 1000).Select(number => $"{number}").First(name => Fingerprint(name).Contains('/') && Fingerprint(name).Contains('+'));
        foreach (var written in new[] { Uri.EscapeDataString(Fingerprint(name)), Fingerprint(name) })
        {
            await RegisterAsync(alice, name);

            // As a script writes it, too, that does not know that a slash is to be escaped.
            Assert.Equal((200, Fingerprint(name)), await RemovedAsync(written));
        }

        async Task<(int, string?)> RemovedAsync(string written)
        {
            var (status, body) = await AskAsync(alice, "DELETE", "/api/ssh-keys/" + written);
            return (status, JsonDocument.Parse(body).RootElement.GetProperty("fingerprint").GetString());
        }
    }

    [Theory]
    [InlineData("/app", "/app/ssh-keys", null)]
    [InlineData("/ui/", "/ui/ssh-keys", "../ui/ssh-keys")]
    [InlineData("/", "/ssh-keys", "../ssh-keys")]
    public async Task The_address_a_gateway_gives_leads_to_the_page(string appPath, string page, string? location)
    {
        var server = await StartAsync(configure: config => config.Ui.AppPath = appPath);
        using var http = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false }) { BaseAddress = new Uri(server.BaseUrl) };
        foreach (var path in new[] { "/app/ssh-keys", page }) Assert.Equal(401, (await AskAsync(http, "GET", path)).Status);
        http.DefaultRequestHeaders.Authorization = new("Bearer", server.Token("alice", "viewer"));
        if (location is not null)
        {
            var moved = await http.GetAsync("/app/ssh-keys");
            Assert.Equal((HttpStatusCode.TemporaryRedirect, location), (moved.StatusCode, moved.Headers.Location?.OriginalString));
        }

        var there = await http.GetAsync(page);
        Assert.Contains("\"page_kind\":\"ssh-keys\"", await there.Content.ReadAsStringAsync(), StringComparison.Ordinal);
        Assert.Equal(["uterm_principal=alice", "uterm_surface=operator"], there.Headers.GetValues("Set-Cookie").Take(2).Select(cookie => cookie.Split(';')[0]));
        Assert.Contains("\"ssh_keys\":true", await http.GetStringAsync(appPath.TrimEnd('/') + "/"), StringComparison.Ordinal);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task The_keys_of_a_server_on_disk_are_said_to_last(bool onDisk)
    {
        var server = await StartAsync(onDisk: onDisk);
        using var alice = server.Http(server.Token("alice", "viewer"));
        var said = JsonDocument.Parse(await alice.GetStringAsync("/api/durability/capabilities")).RootElement;
        Assert.Equal(onDisk ? """["resume_tokens","ssh_keys"]""" : "[]", said.GetProperty("durable_state").GetRawText());
        Assert.Equal(onDisk ? "session_registry_runtime_state" : "ssh_keys", said.GetProperty("process_local_state").EnumerateArray().Last().GetString());
        Assert.Equal("SQLite mode persists only the resume-token store and the registered SSH keys.", said.GetProperty("notes")[0].GetString());
    }

    /// <summary>The logger takes a whole one for a secret and writes <c>***</c>; the chain has no such rule.</summary>
    [Fact]
    public async Task The_log_shows_a_part_of_a_fingerprint_and_the_chain_the_whole()
    {
        var digest = Fingerprint("laptop");
        var trail = new AuditTrail { OnAction = _audited.Add };
        var log = Path.Combine(_directory, "audit.log");
        await trail.ResumeAsync(log, new MemoryEngine());
        trail.Record("ssh_key.add", detail: new Dictionary<string, object?> { ["fingerprint"] = digest, ["key"] = $"of {digest}!", ["expires_at"] = 5.0 });
        var shown = (Dictionary<string, object?>)_audited[^1]["detail"]!;
        Assert.Equal((digest[..39] + "...", $"of {digest[..39]}...!", 5.0), (shown["fingerprint"], shown["key"], shown["expires_at"]));
        Assert.Equal(digest, JsonDocument.Parse(await File.ReadAllTextAsync(log)).RootElement.GetProperty("detail").GetProperty("fingerprint").GetString());
        foreach (var length in new[] { 42, 44, 64 })
        {
            var other = "SHA256:" + new string('a', length);
            Assert.Equal(other, AuditTrail.LegibleFingerprints(other));
        }
    }
}
