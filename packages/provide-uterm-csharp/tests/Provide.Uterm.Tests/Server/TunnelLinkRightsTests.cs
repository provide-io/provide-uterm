//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A tunnel's link is for the terminal, and beside whoever signed in: a control link drives
/// it, a share link shows it, and neither manages the session or takes anything away.
/// </summary>
public sealed class TunnelLinkRightsTests
{
    private const string Corpus = "security_requests_golden.json";

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    private static async Task<C100Server> TunnelledAsync(string kind = "shell")
    {
        var server = await C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Sessions =
                [
                    .. new[] { "s1", "s2" }.Select(id => new SessionDefinition
                    {
                        SessionId = id, ConnectorType = kind, AutoStart = false, Owner = "alice", Visibility = kind == "ushell" ? "public" : "private",
                    }),
                ];
            },
            Deps = (cfg, hub) =>
            {
                cfg.Auth.Mode = "header";
                cfg.Auth.HeaderModeAcknowledged = true;
                return C100Server.Default(cfg, hub, tunnels: new MemoryTunnelStore());
            },
        });
        server.Deps.TunnelStore!.PutToken("s1", new TokenRecord
        {
            ShareTokenHash = TunnelTokens.HashToken("share"),
            ControlTokenHash = TunnelTokens.HashToken("control"),
            ExpiresAt = double.MaxValue,
        });
        Assert.True(server.Hub.Conn.RegisterWorker("s1", new Silent()));
        if (kind == "ushell")
        {
            server.Deps.Profiles!.CreateProfile(new ConnectionProfile { ProfileId = "p1", Owner = "alice", Name = "hers", ConnectorType = kind, Visibility = "shared" });
        }

        return server;
    }

    private static HttpClient Client(C100Server server, Dictionary<string, string> headers)
    {
        var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
        foreach (var (name, value) in headers) http.DefaultRequestHeaders.Add(name, value);
        return http;
    }

    private static async Task<string?> RoleAsync(C100Server server, Dictionary<string, string> headers)
    {
        using var socket = new ClientWebSocket();
        foreach (var (name, value) in headers) socket.Options.SetRequestHeader(name, value);
        try
        {
            await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/browser/s1/term"), CancellationToken.None);
        }
        catch (WebSocketException)
        {
            return null;
        }

        // Whoever may not see it is let on, and told so by the close.
        if (await C100Server.NextMessageAsync(socket) is not { } first) return null;
        var hello = new ControlFrameDecoder().Feed(first).OfType<ControlChunk>().First();
        return (string)hello.Control["role"]!;
    }

    [Theory]
    [InlineData("shell", "share")]
    [InlineData("shell", "control")]
    [InlineData("shell", null)]
    [InlineData("ushell", "share")]
    [InlineData("ushell", "control")]
    [InlineData("ushell", null)]
    public async Task A_link_stands_beside_who_signed_in(string kind, string? link)
    {
        var section = Golden(Corpus, kind == "ushell" ? kind : "tunnel_links");
        var requests = section.GetProperty("requests").EnumerateArray().ToList();
        Assert.Equal(kind == "ushell" ? 39 : 23, requests.Count);
        var cases = section.GetProperty("cases").EnumerateArray().Where(one => Text(one, "link") == link).ToList();
        Assert.Equal(5, cases.Count);
        var wrong = new List<string>();
        foreach (var one in cases)
        {
            var who = one.GetProperty("who").EnumerateObject().ToDictionary(header => header.Name, header => header.Value.GetString()!);
            if (link is not null) who["cookie"] = $"uterm_tunnel_s1={link}";
            for (var i = 0; i < requests.Count; i++)
            {
                await using var server = await TunnelledAsync(kind);
                var path = Text(requests[i], "path")!;
                if (path.Contains("{lease}", StringComparison.Ordinal))
                {
                    using var admin = Client(server, new() { ["x-uterm-principal"] = "admin", ["x-uterm-role"] = "admin" });
                    var (_, held) = await SendAsync(admin, "POST", "/worker/s1/hijack/acquire", "{}");
                    Assert.True(held.TryGetProperty("hijack_id", out _), held.GetRawText());
                    path = path.Replace("{lease}", held.GetProperty("hijack_id").GetString(), StringComparison.Ordinal);
                }

                using var http = Client(server, who);
                var body = requests[i].GetProperty("body");
                using var request = new HttpRequestMessage(new HttpMethod(Text(requests[i], "method")!), path)
                {
                    Content = body.ValueKind == JsonValueKind.Null ? null : new StringContent(body.GetRawText(), Encoding.UTF8, "application/json"),
                };
                using var answer = await http.SendAsync(request);
                var expected = one.GetProperty("statuses")[i].GetInt32();
                if ((int)answer.StatusCode != expected) wrong.Add($"{one.GetProperty("who")} {request.Method} {path}: {(int)answer.StatusCode}, not {expected}");
            }

            await using var live = await TunnelledAsync(kind);
            var role = await RoleAsync(live, who);
            if (role != Text(one, "role")) wrong.Add($"{one.GetProperty("who")}: at the terminal {role}, not {Text(one, "role")}");
            if (kind != "ushell") continue;
            foreach (var (what, id, expected) in new[] { ("sessions", "session_id", "listed"), ("profiles", "profile_id", "profiles") })
            {
                using var http = Client(live, who);
                var (status, listed) = await SendAsync(http, "GET", $"/api/{what}", null);
                var told = status == 200 ? JsonSerializer.Serialize(listed.EnumerateArray().Select(item => item.GetProperty(id).GetString()).Order()) : "null";
                if (told != JsonSerializer.Serialize(one.GetProperty(expected))) wrong.Add($"{one.GetProperty("who")}: {what} {told}, not {one.GetProperty(expected)}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>A policy engine that allows everything and notes whom it is asked about.</summary>
    private sealed class Lenient(bool admins = true) : IAuthorizationProvider
    {
        public List<string> Asked { get; } = [];

        private bool Ask(Principal p, string what)
        {
            Asked.Add($"{p.SubjectId} {what}");
            return true;
        }

        public bool CanReadProfile(Principal p, ConnectionProfile profile) => Ask(p, "profile");
        public bool CanMutateProfile(Principal p, ConnectionProfile profile) => Ask(p, "profile.mutate");
        public StringSet CapabilitiesFor(Principal p) => Ask(p, "capabilities") ? StringSet.Of("everything") : [];
        public bool HasCapability(Principal p, string capability) => Ask(p, capability);
        public bool IsAdmin(Principal p) => Ask(p, "admin") && admins;
        public bool IsOwner(Principal p, SessionDefinition session) => Ask(p, "owner");
        public bool CanReadSession(Principal p, SessionDefinition session) => Ask(p, "read");
        public bool CanReadRecording(Principal p, SessionDefinition session) => Ask(p, "recording");
        public bool CanCreateSession(Principal p) => Ask(p, "create");
        public bool CanMutateSession(Principal p, SessionDefinition session, string action) => Ask(p, action);
        public string ResolveBrowserRole(Principal p, SessionDefinition session) => Ask(p, "role") && p.TunnelShareRole is null && admins ? "viewer" : "operator";
    }

    /// <summary>Who may manage a session is no question about somebody who only holds a link to its terminal.</summary>
    [Fact]
    public void A_policy_engine_is_not_asked_who_a_link_is()
    {
        var engine = new Lenient();
        var authz = new AuthorizationService(engine);
        var session = new SessionDefinition { SessionId = "s1", Owner = "alice", TenantId = "t" };
        var link = new Principal { SubjectId = "share:s1:operator", Roles = StringSet.Of("admin"), AdminSessionScope = "s1", TunnelShareRole = "operator" };

        var guest = Principal.Anonymous().With(link);
        Assert.True(guest.IsOnlyALink);
        Assert.Equal("share:s1:operator", guest.SubjectId);
        Assert.Empty(authz.CapabilitiesFor(guest));
        Assert.False(authz.IsAdmin(guest));
        Assert.False(authz.IsOwner(guest, session));
        Assert.False(authz.HasCapability(guest, "session.read"));
        Assert.False(authz.CanCreateSession(guest));
        Assert.False(authz.CanMutateSession(guest, session, "session.control.delete"));
        Assert.False(authz.CanReadSession(guest, session, byLink: false));
        Assert.Empty(engine.Asked);

        // About the terminal it is, and about whoever signed in as well.
        Assert.True(authz.CanDriveSession(guest, session, "session.control.hijack"));
        Assert.Equal(["share:s1:operator session.control.hijack"], engine.Asked);
        engine.Asked.Clear();
        var bob = new Principal { SubjectId = "bob", TenantId = "t", DisplayName = "Bob", Roles = StringSet.Of("viewer") }.With(link);
        Assert.False(bob.IsOnlyALink);
        Assert.Equal(("bob", "t", "Bob"), (bob.SubjectId, bob.TenantId, bob.Name));
        Assert.Equal("operator", authz.ResolveBrowserRole(bob, session));
        Assert.Equal(["share:s1:operator role", "bob role"], engine.Asked);
        engine.Asked.Clear();
        Assert.True(authz.IsAdmin(bob));
        Assert.Equal(["bob admin"], engine.Asked);

        // The cutoff of a session's viewers is for those whom an embedder let in.
        Assert.False(AuthorizationService.IsShareViewer(new Principal { SubjectId = "share:s1:x" }.With(link), "s1"));
        Assert.True(AuthorizationService.IsShareViewer(new Principal { SubjectId = "share:s1:x" }, "s1"));
    }

    /// <summary>
    /// A policy engine that lets everybody do everything opens no ushell to somebody it does
    /// not call an admin. A hosted <c>pty</c> is one too, until it starts a program.
    /// </summary>
    [Theory]
    [InlineData("ushell", false)]
    [InlineData(" UShell ", false)]
    [InlineData("pty", false)]
    [InlineData("shell", true)]
    [InlineData("ssh", true)]
    public void No_policy_engine_opens_ushell_to_somebody_who_is_no_admin(string connector, bool allowed)
    {
        var authz = new AuthorizationService(new Lenient(admins: false));
        var session = new SessionDefinition { SessionId = "s1", Owner = "alice", ConnectorType = connector };
        var alice = new Principal { SubjectId = "alice", Roles = StringSet.Of("operator") };
        Assert.Equal(Enumerable.Repeat(allowed, 7), new[]
        {
            authz.CanUseConnector(alice, connector), authz.IsOwner(alice, session), authz.CanReadSession(alice, session),
            authz.CanReadRecording(alice, session), authz.CanMutateSession(alice, session, "session.control.delete"),
            authz.CanDriveSession(alice, session, "session.control.hijack"), authz.ResolveBrowserRole(alice, session) == "operator",
        });
    }
}
