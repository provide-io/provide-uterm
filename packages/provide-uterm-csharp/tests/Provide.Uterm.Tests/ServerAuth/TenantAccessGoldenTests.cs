//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using Provide.Uterm.Tests.Vnc;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Sessions belong to a tenant: who reaches one by which way, as the reference answers.
/// </summary>
public sealed class TenantAccessGoldenTests
{
    private const string Corpus = "tenantaccess_golden.json";
    private const string Nowhere = "nowhere";
    private const string Lease = "00000000-0000-0000-0000-000000000000";
    private const string Link = "the-control-link";
    private const string Stranger = "boss of globex";
    private const string Public = "acmes-public";

    private static readonly string[] Ids = [.. Golden(Corpus, "sessions").EnumerateArray().Select(one => Text(one, "session_id")!)];

    private static readonly string[] Asking =
        [.. Golden(Corpus, "people").EnumerateObject().Select(one => one.Name).Where(name => !name.StartsWith("ann", StringComparison.Ordinal))];

    private static Task<C100Server> StartAsync(
        bool described = true, bool observers = false, int connections = 25) => C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Auth.AllowAdhocBrowserObservers = observers;
                config.Sessions = !described ? [] :
                [
                    .. Golden(Corpus, "sessions").EnumerateArray().Select(one => new SessionDefinition
                    {
                        SessionId = Text(one, "session_id")!, ConnectorType = "shell", AutoStart = false, Presence = true,
                        Owner = Text(one, "owner"), TenantId = Text(one, "tenant_id"), Visibility = Text(one, "visibility")!,
                    }),
                ];
            },
            Hub = hub => hub.MaxConnectionsPerPrincipal = connections,
            Deps = (cfg, hub) =>
            {
                cfg.Auth.Mode = "header";
                cfg.Auth.HeaderModeAcknowledged = true;
                var tunnels = new MemoryTunnelStore();
                foreach (var id in Ids) tunnels.PutToken(id, new TokenRecord { ExpiresAt = double.MaxValue });
                return C100Server.Default(cfg, hub, tunnels: tunnels);
            },
        });

    private static (string Name, string Value)[] Headers(string name, string? link = null)
    {
        var who = Golden(Corpus, "people").GetProperty(name);
        var headers = new List<(string, string)> { ("x-uterm-principal", Text(who, "subject")!), ("x-uterm-role", Text(who, "role")!) };
        if (Text(who, "tenant") is { } tenant) headers.Add(("x-uterm-tenant", tenant));
        if (link is not null) headers.Add(("cookie", link));
        return [.. headers];
    }

    private static HttpClient Client(C100Server server, string name, string? link = null)
    {
        var http = new HttpClient(new HttpClientHandler { UseCookies = false, AllowAutoRedirect = false }) { BaseAddress = new Uri(server.BaseUrl) };
        foreach (var (header, value) in Headers(name, link)) http.DefaultRequestHeaders.Add(header, value);
        return http;
    }

    private static async Task<(int Status, string Body)> AskAsync(HttpClient http, string method, string path, JsonElement body = default)
    {
        using var request = new HttpRequestMessage(new HttpMethod(method), path)
        {
            Content = body.ValueKind is JsonValueKind.Null or JsonValueKind.Undefined
                ? null : new StringContent(body.GetRawText(), Encoding.UTF8, "application/json"),
        };
        using var answer = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
        // An event stream that is let in does not end by itself.
        return ((int)answer.StatusCode, answer.Content.Headers.ContentType?.MediaType == "text/event-stream" ? "" : await answer.Content.ReadAsStringAsync());
    }

    private static JsonElement Body(object body) => JsonSerializer.SerializeToElement(body);

    private static string Of(string path, string sessionId) => path
        .Replace("{session_id}", sessionId, StringComparison.Ordinal).Replace("{worker_id}", sessionId, StringComparison.Ordinal)
        .Replace("{tunnel_id}", sessionId, StringComparison.Ordinal).Replace("{hijack_id}", Lease, StringComparison.Ordinal)
        .Replace("{webhook_id}", "hook-1", StringComparison.Ordinal);

    /// <summary>An answer as the corpus tells it: as for one that is not there, refused, or any other, which is none of a tenant.</summary>
    private static string Said((int Status, string Body) answer, (int Status, string Body) unknown) =>
        answer == unknown ? "not there" : answer.Status == 403 ? "refused" : "in";

    private static string Expected(JsonElement answer) => answer.ValueKind == JsonValueKind.Number ? "in" : answer.GetString()!;

    private static void AssertNone(List<string> wrong) => Assert.True(wrong.Count == 0, string.Join('\n', wrong));

    private static void AssertSame(string what, JsonElement expected, object? actual)
    {
        var seen = JsonSerializer.SerializeToElement(actual);
        Assert.True(JsonElement.DeepEquals(expected, seen), $"{what}\nexpected {expected}\nactual   {seen}");
    }

    [Fact]
    public async Task Every_route_that_names_a_session()
    {
        var doors = Rows(Corpus, "doors", 42);
        var wrong = new List<string>();
        foreach (var name in Asking)
        {
            await using var server = await StartAsync();
            using var http = Client(server, name);
            using var stranger = Client(server, Stranger);
            foreach (var door in doors)
            {
                var (method, path, body) = (Text(door, "method")!, Text(door, "path")!, door.GetProperty("body"));
                async Task<(int, string)> KnockAsync(HttpClient by, string id)
                {
                    var (status, text) = await AskAsync(by, method, Of(path, id), body);
                    return (status, text.Replace(id, "*", StringComparison.Ordinal));
                }

                var unknown = await KnockAsync(stranger, Nowhere);
                Assert.Equal(door.GetProperty("unknown").GetProperty("status").GetInt32(), unknown.Item1);
                AssertSame($"{method} {path}", door.GetProperty("unknown").GetProperty("body"), JsonDocument.Parse(unknown.Item2).RootElement);
                foreach (var id in Ids)
                {
                    var said = Said(await KnockAsync(http, id), unknown);
                    // Links that somebody took back are answered as those that never were.
                    if (path == "/api/tunnels/{tunnel_id}/tokens" && server.Deps.TunnelStore!.GetToken(id) is null) said = "in";
                    var expected = Expected(door.GetProperty("answers").GetProperty(id).GetProperty(name));
                    if (said != expected) wrong.Add($"{name}: {method} {Of(path, id)}: {said}, not {expected}");
                }
            }
        }

        AssertNone(wrong);
    }

    private static async Task<ClientWebSocket> OpenAsync(C100Server server, string sessionId, string name)
    {
        var socket = new ClientWebSocket();
        foreach (var (header, value) in Headers(name)) socket.Options.SetRequestHeader(header, value);
        await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/browser/{sessionId}/term"), CancellationToken.None);
        return socket;
    }

    /// <summary>The first frame of a type that a browser gets, those before it in <paramref name="seen"/>; null once it is closed.</summary>
    private static async Task<Dictionary<string, object?>?> UntilAsync(ClientWebSocket socket, string type, List<string>? seen = null)
    {
        while (await C100Server.NextMessageAsync(socket) is { } message)
        {
            foreach (var frame in new ControlFrameDecoder().Feed(message).OfType<ControlChunk>().Select(one => one.Control))
            {
                if ((string)frame["type"]! == type) return frame;
                seen?.Add((string)frame["type"]!);
            }
        }

        return null;
    }

    private static async Task<object> HelloAsync(C100Server server, string sessionId, string name)
    {
        try
        {
            using var socket = await OpenAsync(server, sessionId, name);
            var hello = Assert.IsType<Dictionary<string, object?>>(await UntilAsync(socket, "hello"));
            return new { presence = hello.GetValueOrDefault("presence_enabled") is true, role = hello["role"] };
        }
        catch (WebSocketException)
        {
            return await UnopenedAsync(server, $"/ws/browser/{sessionId}/term", name);
        }
    }

    private static async Task<object> UnopenedAsync(C100Server server, string path, string name)
    {
        using var http = Client(server, name);
        var (status, body, challenge) = await RefusedAsync(http, path);
        Assert.Equal(status == 401 ? "Bearer" : "", challenge);
        return new { body, status };
    }

    [Fact]
    public async Task Every_socket_of_a_session()
    {
        var sockets = Rows(Corpus, "sockets", 4);
        await using var server = await StartAsync();
        foreach (var id in (string[])[.. Ids, Nowhere])
        {
            Assert.True(server.Hub.Conn.RegisterWorker(id, new RecordingWorker()));
            foreach (var name in Asking)
            {
                AssertSame($"{name} at {id}", sockets[0].GetProperty("answers").GetProperty(id).GetProperty(name), await HelloAsync(server, id, name));
                var (code, reason) = await VncDoorTests.KnockAsync(server.BaseUrl, Of(Text(sockets[1], "path")!, id), Headers(name));
                AssertSame($"{name} at the console of {id}", sockets[1].GetProperty("answers").GetProperty(id).GetProperty(name), new { code, reason });
                foreach (var socket in sockets[2..])
                {
                    var path = Of(Text(socket, "path")!, id);
                    AssertSame($"{name} at {path}", socket.GetProperty("answers").GetProperty(id).GetProperty(name), await UnopenedAsync(server, path, name));
                }
            }
        }
    }

    /// <summary>A policy service that is asked and does not answer.</summary>
    private sealed class Undecided(Task answered) : IAuthorizationProvider
    {
        private readonly LocalAuthorizationProvider _local = new();

        public StringSet CapabilitiesFor(Principal p) => _local.CapabilitiesFor(p);
        public bool HasCapability(Principal p, string capability) => _local.HasCapability(p, capability);
        public bool IsAdmin(Principal p) => _local.IsAdmin(p);
        public bool IsOwner(Principal p, SessionDefinition session) => _local.IsOwner(p, session);
        public bool CanReadSession(Principal p, SessionDefinition session) => answered.Wait(TimeSpan.FromSeconds(30));
        public bool CanReadRecording(Principal p, SessionDefinition session) => _local.CanReadRecording(p, session);
        public bool CanCreateSession(Principal p) => _local.CanCreateSession(p);
        public bool CanMutateSession(Principal p, SessionDefinition session, string action) => _local.CanMutateSession(p, session, action);
        public bool CanReadProfile(Principal p, ConnectionProfile profile) => _local.CanReadProfile(p, profile);
        public bool CanMutateProfile(Principal p, ConnectionProfile profile) => _local.CanMutateProfile(p, profile);
        public string ResolveBrowserRole(Principal p, SessionDefinition session) => _local.ResolveBrowserRole(p, session);
    }

    /// <summary>
    /// It may be somebody else's by the next time, so it is no 403, after which nobody would
    /// ask again.
    /// </summary>
    [Fact]
    public async Task A_terminal_of_which_nobody_can_say_who_may_open_it()
    {
        var answered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var server = await C100Server.StartAsync(new()
        {
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, authz: new AuthorizationService(new Undecided(answered.Task))),
        });
        using var http = server.Http(server.AdminToken);
        server.Server.RoleLimit = TimeSpan.FromMilliseconds(20);
        try
        {
            Assert.Equal(
                (503, """{"detail":"browser role resolution failed"}""", ""), await RefusedAsync(http, $"/ws/browser/{C100Server.Session}/term"));
            Assert.Equal(1, server.Deps.Metrics.GetSnapshot()["browser_role_resolution_timeout"]);
        }
        finally
        {
            answered.SetResult();
        }
    }

    [Fact]
    public async Task What_is_listed_and_deleted_together()
    {
        foreach (var name in Asking)
        {
            var row = Golden(Corpus, "lists").GetProperty(name);
            await using var server = await StartAsync();
            using var http = Client(server, name);
            var (_, sessions) = await SendAsync(http, "GET", "/api/sessions");
            var owners = new SortedDictionary<string, string?>(StringComparer.Ordinal);
            var tenants = new SortedDictionary<string, string?>(StringComparer.Ordinal);
            foreach (var one in sessions.EnumerateArray())
            {
                var id = Text(one, "session_id")!;
                owners[id] = Text(one, "owner");
                tenants[id] = Text(one, "tenant_id");
                var (_, alone) = await SendAsync(http, "GET", $"/api/sessions/{id}");
                Assert.Equal((owners[id], tenants[id]), (Text(alone, "owner"), Text(alone, "tenant_id")));
            }

            var (status, _) = await SendAsync(http, "DELETE", "/api/sessions", """{"filter": {}}""");
            var deleted = Ids.Where(id => !server.Deps.Registry.TryGetDefinition(id, out _)).Order(StringComparer.Ordinal);
            AssertSame(name, row, new { bulk_delete = status, deleted, listed = owners.Keys, owners, tenants });
        }
    }

    [Fact]
    public async Task What_happened_in_a_public_session()
    {
        var events = Golden(Corpus, "events");
        var written = events.GetProperty("written").EnumerateArray().ToList();
        Assert.Equal(10, written.Count);
        var insiders = events.GetProperty("insiders").EnumerateArray().Select(one => one.GetString()).ToList();
        foreach (var name in Asking)
        {
            await using var server = await StartAsync();
            Assert.True(server.Hub.Conn.RegisterWorker(Public, new RecordingWorker()));
            foreach (var one in written)
            {
                server.Hub.AppendEventData(
                    Public, Text(one, "type")!, ControlChannelCodec.JsonElementToDictionary(one.GetProperty("data")));
            }

            using var http = Client(server, name);
            var expected = insiders.Contains(name)
                ? written.Select(one => new { type = Text(one, "type"), data = one.GetProperty("data") })
                : written.Where(one => one.GetProperty("watching").ValueKind != JsonValueKind.Null)
                    .Select(one => new { type = Text(one, "type"), data = one.GetProperty("watching") });
            var (_, read) = await SendAsync(http, "GET", $"/api/sessions/{Public}/events");
            AssertSame(name, JsonSerializer.SerializeToElement(expected), read.EnumerateArray().Select(one => new { type = Text(one, "type"), data = one.GetProperty("data") }));

            // Whoever waits for them is told no more.
            var watch = SendAsync(http, "GET", $"/api/sessions/{Public}/events/watch?timeout_ms=300&event_types=annotation,approval_resolved");
            while (!watch.IsCompleted)
            {
                server.Hub.AppendEventData(Public, "approval_resolved", new() { ["request_id"] = "r2" });
                server.Hub.AppendEventData(Public, "annotation", new() { ["label"] = "there", ["principal"] = "alice" });
                await Task.WhenAny(watch, Task.Delay(20));
            }

            var told = (await watch).Body.GetProperty("events").EnumerateArray()
                .Select(one => $"{Text(one, "type")} {one.GetProperty("data").TryGetProperty("principal", out _)}").Distinct().Order();
            Assert.Equal(insiders.Contains(name) ? ["annotation True", "approval_resolved False"] : ["annotation False"], told);
        }
    }

    [Fact]
    public async Task What_a_public_session_tells_its_browsers()
    {
        var frames = Golden(Corpus, "frames").EnumerateObject().ToList();
        Assert.Equal(10, frames.Count);
        await using var server = await StartAsync();
        foreach (var name in new[] { "alice of acme", Stranger })
        {
            using var socket = await OpenAsync(server, Public, name);
            var ping = ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "ping" });
            await socket.SendAsync(Encoding.UTF8.GetBytes(ping), WebSocketMessageType.Text, true, CancellationToken.None);
            Assert.NotNull(await UntilAsync(socket, "pong"));
            foreach (var type in frames.Select(one => one.Name).Append("the_end"))
            {
                await server.Hub.Conn.BroadcastToBrowsersAsync(Public, new() { ["type"] = type, ["screen"] = "", ["cols"] = 80, ["rows"] = 25 });
            }

            var got = new List<string>();
            Assert.NotNull(await UntilAsync(socket, "the_end", got));
            Assert.Equal(frames.Where(one => name != Stranger || one.Value.GetBoolean()).Select(one => one.Name), got.Where(type => frames.Exists(one => one.Name == type)));
        }
    }

    [Fact]
    public async Task A_relay_login_can_be_closed_only_by_its_tenant()
    {
        const string path = "/api/pam-events";
        static string Login(string? kind) => JsonSerializer.Serialize(new { @event = kind, username = "ada", tty = "/dev/pts/3", mode = "capture" });
        foreach (var row in Rows(Corpus, "logins", 16))
        {
            await using var server = await StartAsync(described: false);
            using var alice = Client(server, "alice of acme");
            var opened = await SendAsync(alice, "POST", path, Login("open"));
            Assert.Equal(200, opened.Status);
            var id = Text(opened.Body, "session_id")!;
            Assert.Equal("pam-ada-3", id);
            Assert.True(server.Deps.Registry.TryGetDefinition(id, out var before));
            Assert.Equal(("ada", "acme", "operator", false, false), (before.Owner, before.TenantId, before.Visibility, before.AutoStart, before.RecordingEnabled));
            Assert.Equal(["pam", "capture", "ada"], before.Tags);
            using var client = Client(server, Text(row, "by")!);
            var answer = await SendAsync(client, "POST", path, Login(Text(row, "event")));
            Assert.Equal(row.GetProperty("status").GetInt32(), answer.Status);
            Assert.Equal(row.GetProperty("there").GetBoolean(), server.Deps.Registry.TryGetDefinition(id, out var after));
            if (after is not null) Assert.Same(before, after);
        }
    }

    private static readonly object Profile = new { name = "p", connector_type = "ssh", host = "192.0.2.1" };

    private static async Task<string> MakeProfileAsync(HttpClient http, object profile) =>
        Text((await SendAsync(http, "POST", "/api/profiles", JsonSerializer.Serialize(profile))).Body, "profile_id")!;

    [Fact]
    public async Task Whatever_somebody_makes_is_of_his_tenant()
    {
        foreach (var row in Rows(Corpus, "makes", 8))
        {
            var (method, template) = (Text(row, "method")!, Text(row, "path")!);
            var made = row.GetProperty("tenant_id");
            var changes = made.ValueKind == JsonValueKind.Null;
            foreach (var name in changes ? ["alice of acme"] : made.EnumerateObject().Select(one => one.Name))
            {
                await using var server = await StartAsync(described: changes);
                using var http = Client(server, name);
                var path = template.Replace("{profile_id}", await MakeProfileAsync(http, Profile), StringComparison.Ordinal);
                var body = row.GetProperty("body").EnumerateObject().ToDictionary(one => one.Name, one => (object?)one.Value);
                var (status, refused) = await SendAsync(http, method, path, JsonSerializer.Serialize(new Dictionary<string, object?>(body) { ["tenant_id"] = "acme" }));
                AssertSame($"{name} {method} {template}", row.GetProperty("refused"), new { body = refused, status });
                if (changes) continue;
                var (_, said) = await SendAsync(http, method, path, JsonSerializer.Serialize(body));
                if ((said.TryGetProperty("session_id", out var id) || said.TryGetProperty("tunnel_id", out id)) && id.GetString() is { } sessionId)
                {
                    said = (await SendAsync(http, "GET", $"/api/sessions/{sessionId}")).Body;
                }

                Assert.True(said.TryGetProperty("tenant_id", out var tenant), $"{name} {path}: {said}");
                Assert.Equal((name, path, Text(made, name)), (name, path, tenant.GetString()));
            }
        }
    }

    [Fact]
    public async Task A_profile_is_of_its_owner_or_shared_in_his_tenant()
    {
        var wrong = new List<string>();
        foreach (var row in Rows(Corpus, "profiles", 2))
        {
            foreach (var name in Asking)
            {
                await using var server = await StartAsync(described: false);
                using var owner = Client(server, "alice of acme");
                using var http = Client(server, name);
                var made = await MakeProfileAsync(owner, new { name = "p", connector_type = "ssh", host = "192.0.2.1", visibility = Text(row, "visibility") });
                var listed = (await SendAsync(http, "GET", "/api/profiles")).Body.EnumerateArray().Any(one => Text(one, "profile_id") == made);
                Assert.Equal((name, row.GetProperty("listed").GetProperty(name).GetBoolean()), (name, listed));
                foreach (var (door, body) in new[] { ("GET", null), ("PUT", new { name = "renamed" }), ("POST", new { }), ("DELETE", (object?)null) })
                {
                    var said = new List<(int, string)>();
                    var path = "/api/profiles/{profile_id}" + (door == "POST" ? "/connect" : "");
                    foreach (var id in new[] { made, "profile-0" })
                    {
                        var (status, text) = await AskAsync(http, door, path.Replace("{profile_id}", id, StringComparison.Ordinal), body is null ? default : Body(body));
                        said.Add((status, text.Replace(id, "*", StringComparison.Ordinal)));
                    }

                    var expected = Expected(row.GetProperty("answers").GetProperty($"{door} {path}").GetProperty(name));
                    if (Said(said[0], said[1]) != expected) wrong.Add($"{name}: {door} {path}, {Text(row, "visibility")}: {said[0]}, not {expected}");
                }
            }
        }

        AssertNone(wrong);
    }

    [Fact]
    public async Task Who_decides_about_what_waits()
    {
        var approvals = Golden(Corpus, "approvals");
        var waiting = approvals.GetProperty("waiting").EnumerateObject().ToList();
        Assert.Equal(6, waiting.Count);
        foreach (var name in Asking)
        {
            await using var server = await StartAsync();
            using var http = Client(server, name);
            var now = new RealClock().Wall();
            foreach (var one in waiting)
            {
                string[] members = [.. one.Value.EnumerateArray().Select(id => id.GetString()!)];
                Assert.True(server.Hub.Approvals.Add(new ApprovalRequest
                {
                    Id = one.Name, WorkerId = members.Length > 1 ? "" : members[0], SubmitterId = "alice", Command = "reboot",
                    CreatedAt = now, ExpiresAt = now + 60, IsFanout = members.Length > 1, WorkerIds = members.Length > 1 ? members : [],
                }));
            }

            var (status, listed) = await SendAsync(http, "GET", "/api/approvals");
            var sees = status == 200 ? (object)listed.EnumerateArray().Select(one => Text(one, "id")).Order(StringComparer.Ordinal) : "refused";
            async Task<(int, string)> RejectAsync(string id)
            {
                var (code, text) = await AskAsync(http, "POST", $"/api/approvals/{Uri.EscapeDataString(id)}/reject");
                return (code, text.Replace(id, "*", StringComparison.Ordinal));
            }

            var unknown = await RejectAsync("unknown");
            var rejects = new SortedDictionary<string, object>(StringComparer.Ordinal);
            foreach (var one in waiting)
            {
                var said = await RejectAsync(one.Name);
                rejects[one.Name] = said.Item1 == 403 ? "refused" : said == unknown ? "not there" : said.Item1;
            }

            AssertSame(name, approvals.GetProperty("people").GetProperty(name), new { rejects, sees });
        }
    }

    [Fact]
    public async Task Whom_a_group_is_made_of_and_who_uses_it()
    {
        var groups = Golden(Corpus, "groups");
        Assert.Equal(21, groups.GetProperty("made").GetArrayLength());
        foreach (var row in groups.GetProperty("made").EnumerateArray())
        {
            await using var server = await StartAsync();
            using var http = Client(server, Text(row, "by")!);
            var (status, body) = await SendAsync(
                http, "POST", "/api/fanout/groups", JsonSerializer.Serialize(new { name = "g", worker_ids = row.GetProperty("members") }));
            Assert.Equal(
                (row.GetRawText(), row.GetProperty("status").GetInt32(), Text(row, "error")),
                (row.GetRawText(), status, body.TryGetProperty("error", out var error) ? error.GetString() : null));
        }

        var seen = groups.GetProperty("seen").EnumerateObject().ToList();
        Assert.Equal(5, seen.Count);
        foreach (var one in seen)
        {
            await using var server = await StartAsync();
            using var maker = Client(server, "boss of acme");
            using var http = Client(server, one.Name);
            var (_, group) = await SendAsync(maker, "POST", "/api/fanout/groups", """{"name": "g", "worker_ids": ["acmes-private"]}""");
            var at = $"/api/fanout/groups/{Text(group, "group_id")}";
            Assert.Equal(204, (await SendAsync(maker, "POST", $"{at}/grants", """{"grantee": "ann"}""")).Status);
            var lists = (await SendAsync(http, "GET", "/api/fanout/groups")).Body.GetArrayLength() == 1;
            var sends = (await SendAsync(http, "POST", $"{at}/send", """{"data": "x"}""")).Status;
            var grants = (await SendAsync(http, "POST", $"{at}/grants", """{"grantee": "eve"}""")).Status;
            var deletes = (await SendAsync(http, "DELETE", at)).Status;
            AssertSame(one.Name, one.Value, new { deletes, grants, lists, sends });
        }
    }

    [Fact]
    public async Task Who_ends_the_lease_of_another()
    {
        foreach (var row in Rows(Corpus, "leases", 14))
        {
            const string id = "acmes-private";
            await using var server = await StartAsync();
            Assert.True(server.Hub.Conn.RegisterWorker(id, new RecordingWorker()));
            server.Deps.TunnelStore!.PutToken(id, new TokenRecord { ControlTokenHash = TunnelTokens.HashToken(Link), ExpiresAt = double.MaxValue });
            const string cookie = $"uterm_tunnel_{id}={Link}";
            var holder = Text(row, "held_by")!;
            using var held = Client(server, holder, holder == "alice of globex" ? cookie : null);
            using var http = Client(server, Text(row, "released_by")!, row.GetProperty("link").GetBoolean() ? cookie : null);
            var (_, lease) = await SendAsync(held, "POST", $"/worker/{id}/hijack/acquire", """{"lease_s": 60}""");
            var (status, _) = await SendAsync(http, "POST", $"/worker/{id}/hijack/{Text(lease, "hijack_id")}/release");
            Assert.Equal((row.GetRawText(), row.GetProperty("status").GetInt32()), (row.GetRawText(), status));
        }
    }

    [Fact]
    public async Task Connections_are_counted_for_each_person()
    {
        foreach (var row in Rows(Corpus, "connections", 4))
        {
            await using var server = await StartAsync(connections: 1);
            using var first = await OpenAsync(server, Public, Text(row, "first")!);
            Assert.NotNull(await UntilAsync(first, "hello"));
            using var second = await OpenAsync(server, Public, Text(row, "second")!);
            Assert.Equal((row.GetRawText(), row.GetProperty("refused").GetBoolean()), (row.GetRawText(), await UntilAsync(second, "hello") is null));
        }
    }

    [Fact]
    public async Task A_session_that_nobody_described_is_of_no_tenant()
    {
        foreach (var row in Golden(Corpus, "adhoc").EnumerateObject())
        {
            await using var server = await StartAsync(observers: row.Name == "true");
            Assert.True(server.Hub.Conn.RegisterWorker("adhoc", new RecordingWorker()));
            foreach (var name in Asking)
            {
                if (Text(row.Value, name) is not { } role)
                {
                    using var http = Client(server, name);
                    Assert.Equal((row.Name, name, 403), (row.Name, name, (await RefusedAsync(http, "/ws/browser/adhoc/term")).Status));
                    continue;
                }

                using var socket = await OpenAsync(server, "adhoc", name);
                Assert.Equal((row.Name, name, role), (row.Name, name, (string?)(await UntilAsync(socket, "hello"))?["role"]));
            }
        }
    }
}
