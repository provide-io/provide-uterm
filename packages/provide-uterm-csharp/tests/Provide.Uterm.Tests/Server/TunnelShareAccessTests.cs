//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What the links of a tunnel open, and for how long: the pages, the REST surface and
/// the sockets of that one session, as Python's <c>app/factory_tunnel_auth.py</c> has it.
/// </summary>
public sealed partial class TunnelShareAccessTests
{
    [GeneratedRegex("<script type=['\"]application/json['\"][^>]*>(.*?)</script>", RegexOptions.Singleline)]
    private static partial Regex PageData();

    private sealed record Opened(string Id, string WorkerToken, string Share, string Control);

    private static async Task<Opened> OpenTunnelAsync(C100Server server, string type = "terminal")
    {
        using var http = server.Http(server.AdminToken);
        using var made = await http.PostAsync("/api/tunnels", C100Server.Json(new { tunnel_type = type }));
        return Read(await C100Server.ReadJsonAsync(made));
    }

    private static Opened Read(JsonElement made) => new(
        made.GetProperty("tunnel_id").GetString()!,
        made.GetProperty("worker_token").GetString()!,
        new Uri(made.GetProperty("share_url").GetString()!).PathAndQuery,
        made.GetProperty("control_url").GetString() is { } link ? new Uri(link).PathAndQuery : "");

    /// <summary>Follow a link: a client that holds its cookie, and the page it leads to.</summary>
    private static async Task<(HttpClient Visitor, string Page, string Cookie)> FollowAsync(C100Server server, string link)
    {
        using var visitor = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
        using var answer = await visitor.GetAsync(link);
        Assert.Equal(HttpStatusCode.Found, answer.StatusCode);
        var cookie = Assert.Single(answer.Headers.GetValues("Set-Cookie")).Split(';')[0];
        return (Holder(server, cookie), answer.Headers.Location!.ToString(), cookie);
    }

    private static HttpClient Holder(C100Server server, string cookie)
    {
        var http = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
        http.DefaultRequestHeaders.Add("Cookie", cookie);
        return http;
    }

    private static async Task<int> StatusAsync(HttpClient http, HttpMethod method, string path, object? body = null)
    {
        using var request = new HttpRequestMessage(method, path) { Content = body is null ? null : C100Server.Json(body) };
        using var answer = await http.SendAsync(request);
        return (int)answer.StatusCode;
    }

    private static async Task<HttpStatusCode> SocketAsync(C100Server server, string path, string header, string value)
    {
        using var socket = new ClientWebSocket();
        socket.Options.CollectHttpResponseDetails = true;
        socket.Options.SetRequestHeader(header, value);
        await Record.ExceptionAsync(() => socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}{path}"), CancellationToken.None));
        return socket.HttpStatusCode;
    }

    [Theory]
    [InlineData(false, "terminal", "session", "viewer")]
    [InlineData(false, "http", "inspect", "viewer")]
    [InlineData(true, "terminal", "operator", "operator")]
    [InlineData(true, "http", "operator", "operator")]
    public async Task A_link_opens_its_page(bool control, string type, string page, string role)
    {
        await using var server = await C100Server.StartAsync();
        var tunnel = await OpenTunnelAsync(server, type);
        var (visitor, location, cookie) = await FollowAsync(server, control ? tunnel.Control : tunnel.Share);
        using var _ = visitor;
        Assert.Equal($"/app/{page}/{tunnel.Id}", location);

        var html = await visitor.GetStringAsync(location);
        var data = JsonDocument.Parse(PageData().Match(html).Groups[1].Value).RootElement;
        Assert.Equal(role, data.GetProperty("share_role").GetString());
        Assert.DoesNotContain(cookie.Split('=')[1], html, StringComparison.Ordinal);
        Assert.Equal(HttpStatusCode.SwitchingProtocols, await SocketAsync(server, $"/ws/browser/{tunnel.Id}/term", "Cookie", cookie));
    }

    /// <summary>One session, to look at. Everything else is as closed as it is to a stranger.</summary>
    [Fact]
    public async Task A_viewer_sees_one_session_and_changes_nothing()
    {
        await using var server = await C100Server.StartAsync();
        var tunnel = await OpenTunnelAsync(server);
        var other = await OpenTunnelAsync(server);
        var (visitor, _, cookie) = await FollowAsync(server, tunnel.Share);
        using var __ = visitor;
        var mine = "/api/sessions/" + tunnel.Id;

        foreach (var (method, path, status) in new[]
        {
            (HttpMethod.Get, mine, 200),
            (HttpMethod.Get, mine + "/recording", 403),
            (HttpMethod.Delete, mine, 403),
            (HttpMethod.Post, mine + "/restart", 403),
            (HttpMethod.Post, mine + "/viewers/revoke", 403),
            (HttpMethod.Post, $"/worker/{tunnel.Id}/hijack/acquire", 403),
            (HttpMethod.Get, "/app/", 401),
            (HttpMethod.Get, "/app/connect", 401),
            (HttpMethod.Get, "/api/sessions", 401),
            (HttpMethod.Get, "/api/tunnels", 401),
            (HttpMethod.Get, "/api/metrics", 401),
            (HttpMethod.Post, $"/worker/{tunnel.Id}/disconnect_worker", 401),
            (HttpMethod.Post, $"/worker/{tunnel.Id}/input_mode", 401),
            (HttpMethod.Get, "/api/sessions/" + other.Id, 401),
            (HttpMethod.Get, "/api/sessions/" + C100Server.Session, 401),
            (HttpMethod.Get, "/app/session/" + other.Id, 401),
        })
        {
            Assert.Equal((path, status), (path, await StatusAsync(visitor, method, path, method == HttpMethod.Post ? new { } : null)));
        }

        // Its value under the name of another session is that of a stranger.
        using var forger = Holder(server, $"uterm_tunnel_{other.Id}={cookie.Split('=')[1]}");
        Assert.Equal(401, await StatusAsync(forger, HttpMethod.Get, "/api/sessions/" + other.Id));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, $"/ws/browser/{other.Id}/term", "Cookie", cookie));
    }

    [Fact]
    public async Task An_operator_drives_that_session_and_no_other()
    {
        await using var server = await C100Server.StartAsync();
        var tunnel = await OpenTunnelAsync(server);
        var (visitor, _, _) = await FollowAsync(server, tunnel.Control);
        using var __ = visitor;
        Assert.Equal(200, await StatusAsync(visitor, HttpMethod.Post, $"/api/sessions/{tunnel.Id}/mode", new { input_mode = "hijack" }));
        Assert.Equal(401, await StatusAsync(visitor, HttpMethod.Get, "/api/sessions"));
        Assert.Equal(401, await StatusAsync(visitor, HttpMethod.Post, "/api/sessions", new { session_id = "x" }));
        Assert.Equal(401, await StatusAsync(visitor, HttpMethod.Delete, "/api/sessions/" + C100Server.Session));
        Assert.Equal(403, await StatusAsync(visitor, HttpMethod.Delete, "/api/sessions/" + tunnel.Id));
    }

    /// <summary>The client of a tunnel is given a token of its own, and needs no other.</summary>
    [Fact]
    public async Task The_token_of_a_tunnel_connects_its_worker()
    {
        const string global = "a-worker-bearer-token-of-this-server"; // pragma: allowlist secret
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Auth.WorkerBearerToken = global });
        var tunnel = await OpenTunnelAsync(server);
        var other = await OpenTunnelAsync(server);
        Task<HttpStatusCode> Connect(string id, string token) => SocketAsync(server, "/tunnel/" + id, "Authorization", "Bearer " + token);

        Assert.Equal(HttpStatusCode.SwitchingProtocols, await Connect(tunnel.Id, tunnel.WorkerToken));
        Assert.Equal(HttpStatusCode.SwitchingProtocols, await Connect(tunnel.Id, global));
        Assert.Equal(HttpStatusCode.Unauthorized, await Connect(other.Id, tunnel.WorkerToken));
        Assert.Equal(HttpStatusCode.Unauthorized, await Connect("none", tunnel.WorkerToken));
        Assert.Equal(HttpStatusCode.Unauthorized, await Connect(tunnel.Id, ""));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, $"/ws/worker/{tunnel.Id}/term", "Authorization", "Bearer " + tunnel.WorkerToken));
        // And it says nothing on the pages.
        var (_, _, cookie) = await FollowAsync(server, tunnel.Share);
        Assert.Equal(HttpStatusCode.Unauthorized, await Connect(tunnel.Id, cookie.Split('=')[1]));
    }

    [Fact]
    public async Task Sign_in_ending_before_the_event_stream_opens_returns_an_HTTP_error()
    {
        var clock = new MovingClock();
        await using var server = await C100Server.StartAsync(new()
        {
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock),
        });
        using var admin = server.Http(server.AdminToken);
        clock.Ahead = 7200;
        using var response = await admin.GetAsync($"/api/sessions/{C100Server.Session}/events/stream", HttpCompletionOption.ResponseHeadersRead);
        Assert.Equal(HttpStatusCode.Unauthorized, response.StatusCode);
        Assert.Contains("authentication required", await response.Content.ReadAsStringAsync(), StringComparison.Ordinal);
    }

    private sealed class MovingClock : IClock
    {
        public double Ahead { get; set; }

        public double Wall() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0 + Ahead;

        public double Monotonic() => Environment.TickCount64 / 1000.0 + Ahead;

        public Task SleepAsync(double seconds, CancellationToken cancellationToken = default) =>
            Task.Delay(TimeSpan.FromSeconds(seconds), cancellationToken);
    }

    [Theory]
    [InlineData("rotate")]
    [InlineData("revoke")]
    [InlineData("expire")]
    [InlineData("move")]
    public async Task A_link_ends(string how)
    {
        const string global = "a-worker-bearer-token-of-this-server"; // pragma: allowlist secret
        var clock = new MovingClock();
        await using var server = await C100Server.StartAsync(new()
        {
            Clock = clock,
            Configure = c =>
            {
                c.Auth.WorkerBearerToken = global;
                c.Tunnel.IpBinding = how == "move";
            },
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock, tunnels: new MemoryTunnelStore()),
        });
        var tunnel = await OpenTunnelAsync(server);
        var (visitor, page, cookie) = await FollowAsync(server, tunnel.Share);
        using var _ = visitor;
        Assert.Equal(200, await StatusAsync(visitor, HttpMethod.Get, page));

        using var admin = server.Http(server.AdminToken);
        switch (how)
        {
            case "rotate":
                Assert.Equal(200, await StatusAsync(admin, HttpMethod.Post, $"/api/tunnels/{tunnel.Id}/tokens/rotate"));
                break;
            case "revoke":
                Assert.Equal(200, await StatusAsync(admin, HttpMethod.Delete, $"/api/tunnels/{tunnel.Id}/tokens"));
                break;
            case "expire":
                clock.Ahead = server.Config.Tunnel.TokenTtlS + 1;
                break;
            default:
                server.Deps.TunnelStore!.GetToken(tunnel.Id)!.IssuedIp = "192.0.2.7";
                break;
        }

        Assert.Equal(401, await StatusAsync(visitor, HttpMethod.Get, page));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, $"/ws/browser/{tunnel.Id}/term", "Cookie", cookie));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, "/tunnel/" + tunnel.Id, "Authorization", "Bearer " + tunnel.WorkerToken));
        // An invite nobody has used is no way back in.
        Assert.Equal(how is "move" ? 302 : 403, await StatusAsync(visitor, HttpMethod.Get, tunnel.Control));
    }

    /// <summary>Rotation ends a link. A viewer cutoff is for the tokens an embedder mints, and would end the next link too.</summary>
    [Theory]
    [InlineData("/app")]
    [InlineData("/")]
    [InlineData("/tools/term")]
    public async Task A_viewer_cutoff_does_not_end_a_link(string pages)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Ui.AppPath = pages });
        var tunnel = await OpenTunnelAsync(server);
        var (visitor, page, _) = await FollowAsync(server, tunnel.Share);
        using var __ = visitor;
        using var admin = server.Http(server.AdminToken);
        Assert.Equal(200, await StatusAsync(admin, HttpMethod.Post, $"/api/sessions/{tunnel.Id}/viewers/revoke"));
        Assert.Equal(200, await StatusAsync(visitor, HttpMethod.Get, page));
    }

    /// <summary>
    /// A later session of the same name is another session. Nothing of the old one opens it:
    /// not a cookie, not an invite nobody has used, not the token of the tunnel's client.
    /// </summary>
    [Theory]
    [InlineData("one")]
    [InlineData("all")]
    [InlineData("rotated meanwhile")]
    public async Task A_link_does_not_outlive_its_session(string how)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Auth.WorkerBearerToken = new string('w', 40) });
        var tunnel = await OpenTunnelAsync(server);
        var (viewer, page, cookie) = await FollowAsync(server, tunnel.Share);
        using var _ = viewer;
        using var admin = server.Http(server.AdminToken);
        Assert.Equal(200, await StatusAsync(admin, HttpMethod.Post, $"/api/sessions/{tunnel.Id}/viewers/revoke"));
        var cutoff = server.Deps.Authz.ShareViewerRevocation(tunnel.Id);

        var left = server.Server.EnsureTunnelStore().GetToken(tunnel.Id)!;
        Assert.Equal(200, await StatusAsync(admin, HttpMethod.Delete, how == "all" ? "/api/sessions" : "/api/sessions/" + tunnel.Id, how == "all" ? new { filter = new { } } : null));
        if (how == "rotated meanwhile")
        {
            // A rotation that was under way when the session went.
            server.Server.EnsureTunnelStore().PutToken(tunnel.Id, left);
            server.Server.EnsureTunnelStore().IssueInvites(tunnel.Id, "a", "b", left.ExpiresAt, left.CreatedAt, null);
        }

        Assert.Equal(200, await StatusAsync(admin, HttpMethod.Post, "/api/sessions", new { session_id = tunnel.Id, visibility = "private" }));
        Assert.Equal(401, await StatusAsync(viewer, HttpMethod.Get, page));
        Assert.Equal(401, await StatusAsync(viewer, HttpMethod.Get, "/api/sessions/" + tunnel.Id));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, $"/ws/browser/{tunnel.Id}/term", "Cookie", cookie));
        Assert.Equal(HttpStatusCode.Unauthorized, await SocketAsync(server, "/tunnel/" + tunnel.Id, "Authorization", "Bearer " + tunnel.WorkerToken));
        Assert.Equal(403, await StatusAsync(viewer, HttpMethod.Get, tunnel.Control));
        Assert.Null(server.Server.EnsureTunnelStore().GetToken(tunnel.Id));

        // Whom an embedder's cutoff refused stays refused: its token still names this id.
        Assert.NotNull(cutoff);
        Assert.Equal(cutoff, server.Deps.Authz.ShareViewerRevocation(tunnel.Id));
    }

    /// <summary>An embedder may name a subject like a link's. It is still a token and no link.</summary>
    [Fact]
    public async Task A_subject_named_like_a_link_is_not_one()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.Token($"share:{C100Server.Session}:viewer", "viewer"));
        var html = await http.GetStringAsync("/app/session/" + C100Server.Session);
        var data = JsonDocument.Parse(PageData().Match(html).Groups[1].Value).RootElement;
        Assert.Equal(JsonValueKind.Null, data.GetProperty("share_role").ValueKind);
    }
}
