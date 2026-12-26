//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What the HTTP routes accept, refuse and show, over a socket, against copies of
/// the TypeScript corpora that gen_security_*_golden.py, gen_approvals_golden.py
/// and gen_fanout_routes_golden.py record from Python.
/// </summary>
public sealed class ServerIntegrationSecurityGoldenTests
{
    [Fact]
    public async Task Quick_connect_keeps_the_config_it_was_given_and_answers_without_it()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        foreach (var row in Rows("security_requests_golden.json", "quick_connect", 4))
        {
            var name = Text(row, "name");
            var (status, body) = await SendAsync(http, "POST", "/api/connect", row.GetProperty("payload").GetRawText());
            Assert.Equal((name, 200), (name, status));
            Assert.True(s.Deps.Registry.TryGetDefinition(body.GetProperty("session_id").GetString()!, out var def));
            Assert.True(
                JsonElement.DeepEquals(row.GetProperty("connector_config"), JsonSerializer.SerializeToElement(def.ConnectorConfig)),
                name);
            Assert.False(body.TryGetProperty("connector_config", out _), name);
        }
    }

    [Fact]
    public async Task A_quick_connect_config_may_be_nested_and_a_profile_password_reaches_the_connector()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (_, body) = await SendAsync(http, "POST", "/api/connect", """
            {"connector_type": "ssh", "a": null, "b": false, "c": true, "d": 1.5, "e": {"f": [1]}, "tags": ["t"],
             "connector_config": {"url": 5, "host": "192.0.2.1", "password": "pw"}}
            """);
        Assert.Equal(
            """{"a":null,"b":false,"c":true,"d":1.5,"e":{"f":[1]},"url":5,"host":"192.0.2.1","password":"pw"}""",
            JsonSerializer.Serialize(ConfigOf(s, body)));

        var (_, profile) = await SendAsync(http, "POST", "/api/profiles", """{"host": "192.0.2.1", "port": 22}""");
        var id = profile.GetProperty("profile_id").GetString();
        var (_, connected) = await SendAsync(http, "POST", $"/api/profiles/{id}/connect", """{"password": "pw"}""");
        Assert.Equal(
            """{"host":"192.0.2.1","port":22,"password":"pw"}""", JsonSerializer.Serialize(ConfigOf(s, connected)));
        Assert.False(connected.TryGetProperty("connector_config", out _));
    }

    private static IReadOnlyDictionary<string, object?> ConfigOf(C100Server s, JsonElement session)
    {
        Assert.True(s.Deps.Registry.TryGetDefinition(session.GetProperty("session_id").GetString()!, out var def));
        return def.ConnectorConfig;
    }

    private static C100Server.Options WithClock(IClock clock) => new()
    {
        Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock),
    };

    [Fact]
    public async Task A_tunnel_lifetime_is_a_whole_number_within_bounds()
    {
        var clock = new ManualClock();
        await using var s = await C100Server.StartAsync(WithClock(clock));
        using var http = s.Http(s.AdminToken);
        foreach (var row in Rows("security_requests_golden.json", "tunnel_ttl", 15))
        {
            var name = Text(row, "name");
            var (status, body) = await SendAsync(http, "POST", "/api/tunnels", Text(row, "body"));
            Assert.Equal((name, row.GetProperty("status").GetInt32(), Text(row, "detail")), (name, status, Detail(body)));
            if (status == 200)
            {
                Assert.Equal(
                    (name, row.GetProperty("lifetime_s").GetDouble()),
                    (name, body.GetProperty("expires_at").GetDouble() - clock.Wall()));
            }
        }
    }

    [Theory]
    [InlineData("\" +1_000 \"", 1000)]
    [InlineData("\"\\u0669\\u0660\\u0660\"", 900)] // Arabic-Indic digits
    [InlineData("\"-5\"", 60)]
    [InlineData("\"99999999999999999999\"", 86400)]
    [InlineData("1e300", 86400)]
    [InlineData("\"1__0\"", null)]
    [InlineData("\"_1\"", null)]
    [InlineData("\"1_\"", null)]
    [InlineData("\"+-1\"", null)]
    public async Task Text_holds_a_whole_number_as_the_reference_reads_one(string ttl, int? lifetime)
    {
        var clock = new ManualClock();
        await using var s = await C100Server.StartAsync(WithClock(clock));
        using var http = s.Http(s.AdminToken);
        var (status, body) = await SendAsync(http, "POST", "/api/tunnels", $$"""{"ttl_s": {{ttl}}}""");
        Assert.Equal(lifetime is null ? 422 : 200, status);
        if (lifetime is not null)
        {
            Assert.Equal((double)lifetime, body.GetProperty("expires_at").GetDouble() - clock.Wall());
        }
    }

    [Fact]
    public async Task Text_longer_than_the_reference_reads_is_no_number()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (status, _) = await SendAsync(http, "POST", "/api/tunnels", $$"""{"ttl_s": "{{new string('9', 4301)}}"}""");
        Assert.Equal(422, status);
    }

    [Fact]
    public async Task A_request_no_handler_can_use_is_refused_and_changes_nothing()
    {
        foreach (var row in Rows("security_requests_golden.json", "unusable", 157))
        {
            var name = Text(row, "name");
            var clock = new ManualClock();
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Sessions = [new SessionDefinition { SessionId = "s1", Visibility = "public" }],
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock),
            });
            using var http = s.Http(s.AdminToken);

            // The recorder's session stopped long ago, and is in a group.
            await SendAsync(http, "POST", "/api/sessions/s1/disconnect");
            clock.SetWall(DateTimeOffset.UtcNow.ToUnixTimeSeconds() + 3600);
            var (_, group) = await SendAsync(http, "POST", "/api/fanout/groups", """{"worker_ids": ["s1"], "name": "g"}""");
            var path = Text(row, "path")!.Replace("{group}", group.GetProperty("group_id").GetString());
            // A key belongs to its creator's tenant, and there is none for an admin without one.
            using var ofTenant = s.Http(s.TokenFor("admin", "acme", "admin"));
            var (status, body) = await SendAsync(path == "/api/keys" ? ofTenant : http, Text(row, "method")!, path, Text(row, "body"));
            Assert.Equal((name, row.GetProperty("status").GetInt32(), Text(row, "detail")), (name, status, Detail(body)));
            Assert.Equal(
                (name, string.Join(',', row.GetProperty("sessions").EnumerateArray())),
                (name, string.Join(',', s.Deps.Registry.ListWithDefinitions().Select(item => item.Definition!.SessionId))));
        }
    }

    /// <summary>Whoever opens a session ends the hijack on it, whichever route opens it.</summary>
    [Fact]
    public async Task A_mode_reaches_the_hub_and_opening_ends_a_hijack()
    {
        foreach (var row in Rows("security_requests_golden.json", "mode_changes", 12))
        {
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Sessions = [new SessionDefinition { SessionId = "s1", Visibility = "public", InputMode = Text(row, "before")! }],
            });
            using var http = s.Http(s.AdminToken);
            Assert.True(s.Hub.Conn.RegisterWorker("s1", new DeafWorker()));
            s.Hub.Registry.Get("s1")!.InputMode = Text(row, "before")!;
            if (row.GetProperty("hijacked").GetBoolean())
            {
                // A session that is open is not hijacked by anybody, so it was before it was opened.
                var state = s.Hub.Registry.Get("s1")!;
                (state.InputMode, var mode) = ("hijack", state.InputMode);
                var (taken, _) = await SendAsync(http, "POST", "/worker/s1/hijack/acquire", "{}");
                Assert.Equal((row.ToString(), 200), (row.ToString(), taken));
                state.InputMode = mode;
            }

            var (status, body) = await SendAsync(http, Text(row, "method")!, Text(row, "path")!, row.GetProperty("body").GetRawText());
            Assert.Equal(200, status);
            Assert.Equal(
                (row.ToString(), Text(row, "session"), Text(row, "hub"), row.GetProperty("still_hijacked").GetBoolean()),
                (row.ToString(), Text(body, "input_mode"), s.Hub.Registry.Get("s1")!.InputMode, s.Hub.Lease.StillHijacked("s1")));

            // A later change of something else leaves the mode as it is.
            (_, body) = await SendAsync(http, "PATCH", "/api/sessions/s1", """{"display_name": "D"}""");
            Assert.Equal((row.ToString(), Text(row, "session")), (row.ToString(), Text(body, "input_mode")));
        }
    }

    private sealed class DeafWorker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    /// <summary>A name in a path ends where it ends: a newline after it is no part of a good one.</summary>
    [Theory]
    [InlineData("GET", "/api/sessions/s1%0A/webhooks", "invalid session_id")]
    [InlineData("GET", "/api/profiles/p1%0A", "invalid profile_id")]
    [InlineData("POST", "/worker/s1%0A/hijack/acquire", "invalid worker_id")]
    public async Task A_name_with_a_newline_after_it_is_refused(string method, string path, string detail)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (status, body) = await SendAsync(http, method, path);
        Assert.Equal((422, detail), (status, Detail(body)));
    }

    [Fact]
    public async Task A_fan_out_body_that_is_no_object_is_refused()
    {
        var golden = Golden("fanout_routes_golden.json", "malformed_body");
        Assert.Equal(3, golden.EnumerateObject().Count());
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (_, group) = await SendAsync(http, "POST", "/api/fanout/groups", """{"worker_ids": ["demo"], "name": "g"}""");
        var id = group.GetProperty("group_id").GetString();
        foreach (var (route, path) in new[]
                 {
                     ("create", "/api/fanout/groups"),
                     ("send", $"/api/fanout/groups/{id}/send"),
                     ("grant", $"/api/fanout/groups/{id}/grants"),
                 })
        {
            foreach (var malformed in new[] { "[]", "null", "{", "" })
            {
                var expected = golden.GetProperty(route);
                var (status, body) = await SendAsync(http, "POST", path, malformed);
                Assert.Equal((route, expected.GetProperty("status").GetInt32()), (route, status));
                Assert.True(JsonElement.DeepEquals(expected.GetProperty("body"), body), route);
            }
        }
    }

    [Fact]
    public async Task A_bulk_delete_takes_only_what_its_filter_names()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        foreach (var (id, stop) in new[] { ("running", false), ("stopped", true) })
        {
            await SendAsync(http, "POST", "/api/sessions", $$"""{"session_id": "{{id}}", "connector_type": "ushell"}""");
            await SendAsync(http, "POST", $"/api/sessions/{id}/connect");
            if (stop)
            {
                await SendAsync(http, "POST", $"/api/sessions/{id}/disconnect");
            }
        }

        async Task<(int Status, int Deleted)> DeleteAsync(string? body)
        {
            var (status, answer) = await SendAsync(http, "DELETE", "/api/sessions", body);
            return (status, status == 200 ? answer.GetProperty("deleted").GetInt32() : 0);
        }

        Assert.Equal((422, 0), await DeleteAsync(null));
        Assert.Equal((422, 0), await DeleteAsync("""{"filter": {"older_than_s": "soon"}}"""));
        Assert.Equal((422, 0), await DeleteAsync("""{"filter": {"older_than_s": "1__0"}}"""));
        Assert.Equal((422, 0), await DeleteAsync("""{"filter": {"older_than_s": -Infinity, "state": "NaN \" NaN"}}"""));
        Assert.Equal((200, 0), await DeleteAsync("""{"filter": {"older_than_s": 3600.5}}"""));
        Assert.Equal((200, 0), await DeleteAsync("""{"filter": {"older_than_s": " 3_6\u0660\u0660.5e0 "}}"""));
        Assert.Equal((200, 1), await DeleteAsync("""{"filter": {"older_than_s": 0, "state": "stopped", "state": "stopped"}}"""));
        Assert.False(s.Deps.Registry.TryGetDefinition("stopped", out _));
        Assert.True(s.Deps.Registry.TryGetDefinition("running", out _));
        Assert.Equal((200, s.Deps.Registry.ListWithDefinitions().Count), await DeleteAsync("""{"filter": {}}"""));
        Assert.Empty(s.Deps.Registry.ListWithDefinitions());
    }

    [Fact]
    public async Task A_profile_port_changes_to_a_whole_number_only()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);

        // int() cuts a fraction off a new profile's port; the model refuses one in a change.
        var (_, profile) = await SendAsync(http, "POST", "/api/profiles", """{"host": "h", "port": 22.5}""");
        Assert.Equal(22, profile.GetProperty("port").GetInt32());
        var url = "/api/profiles/" + profile.GetProperty("profile_id").GetString();
        var (status, refusal) = await SendAsync(http, "PUT", url, """{"port": 23.5}""");
        Assert.Equal((422, "port must be a whole number"), (status, Detail(refusal)));
        var (_, changed) = await SendAsync(http, "PUT", url, """{"port": 24.0}""");
        Assert.Equal(24, changed.GetProperty("port").GetInt32());
    }

    [Fact]
    public async Task A_new_session_keeps_its_tags()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        await SendAsync(http, "POST", "/api/sessions", """{"session_id": "tagged", "tags": ["ops"]}""");
        Assert.True(s.Deps.Registry.TryGetDefinition("tagged", out var def));
        Assert.Equal(["ops"], def.Tags);
    }

    [Theory]
    [InlineData("""{"port": 0, "input_mode": "hijack", "visibility": "shared"}""", 200, null)]
    [InlineData("""{"port": null}""", 200, null)]
    [InlineData("""{"port": false}""", 200, null)]
    [InlineData("""{"port": ""}""", 200, null)]
    [InlineData("""{"port": []}""", 200, null)]
    [InlineData("""{"port": {}}""", 200, null)]
    [InlineData("""{"port": {"a": 1}}""", 422, "port must be a whole number")]
    [InlineData("""{"input_mode": "closed"}""", 422, "Input should be 'open' or 'hijack'")]
    public async Task A_profile_takes_an_empty_port_for_none_and_only_modes_that_exist(string body, int status, string? detail)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (created, profile) = await SendAsync(http, "POST", "/api/profiles", body);
        Assert.Equal((status, detail), (created, Detail(profile)));
        if (created == 200)
        {
            Assert.Equal(JsonValueKind.Null, profile.GetProperty("port").ValueKind);
        }
    }

    [Theory]
    [InlineData("""{"port": "2222"}""", 200, 2222)]
    [InlineData("""{"port": null}""", 200, null)]
    [InlineData("""{"name": "n"}""", 200, 22)]
    [InlineData("""{"port": "ssh"}""", 422, 22)]
    [InlineData("""{"visibility": "public"}""", 422, 22)]
    public async Task A_profile_update_is_held_to_the_same_values(string body, int status, int? port)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        var (_, profile) = await SendAsync(http, "POST", "/api/profiles", """{"port": 22}""");
        var path = "/api/profiles/" + profile.GetProperty("profile_id").GetString();
        Assert.Equal(status, (await SendAsync(http, "PUT", path, body)).Status);
        var (_, stored) = await SendAsync(http, "GET", path);
        Assert.Equal(port, stored.GetProperty("port") is { ValueKind: JsonValueKind.Number } kept ? kept.GetInt32() : null);
    }

    [Fact]
    public async Task Nobody_decides_their_own_command_either_way()
    {
        foreach (var row in Rows("approvals_golden.json", "decisions", 16))
        {
            var (from, by) = (Text(row, "submitter_tenant"), Text(row, "decider_tenant"));
            await using var s = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].TenantId = (from ?? by) is null ? null : "acme" });
            s.Hub.Conn.RegisterWorker("demo", new RecordingWorker());
            var browser = new BrowserOf(Text(row, "submitter")!, from);
            s.Hub.Conn.RegisterBrowser("demo", browser, "admin", principal: browser.SubjectId);
            await s.Hub.Conn.ActivateBrowserBroadcastsAsync("demo", browser);
            s.Hub.Router.SetInputMode("demo", "hijack");
            Assert.True(s.Hub.Lease.TryAcquireWs("demo", browser).Ok);
            var parked = await s.Hub.ParkBrowserForApprovalAsync(
                "demo", browser, "ls", new PolicyDecision { Action = PolicyActions.Hold, TimeoutS = 60 });
            var id = parked.RequestId!;
            using var system = s.Http(s.AdminToken);
            var listed = Assert.Single((await SendAsync(system, "GET", "/api/approvals")).Body.EnumerateArray());
            Assert.Equal((Text(row, "submitter"), from), (Text(listed, "submitter_id"), Text(listed, "submitter_tenant_id")));
            using var http = s.Http(s.TokenFor(Text(row, "decider")!, by, "admin"));
            var (status, body) = await SendAsync(http, "POST", $"/api/approvals/{id}/{Text(row, "decision")}");
            Assert.Equal((row.GetRawText(), row.GetProperty("http_status").GetInt32()), (row.GetRawText(), status));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("body"), body), body.GetRawText());
            Assert.Equal(Text(row, "status_after"), s.Hub.Approvals.Get(id)!.Status.ToString().ToLowerInvariant());
        }
    }

    private sealed class BrowserOf(string subject, string? tenant) : RecordingBrowser, IPolicySubject
    {
        public string SubjectId => subject;
        public string? TenantId => tenant;
        public IReadOnlyList<string> Roles => ["admin"];
        public bool OnlyWatches => false;
    }

    /// <summary>Lets everybody hijack, as an authorization webhook can, so that only the lease decides.</summary>
    private sealed class MayHijack : IAuthorizationProvider
    {
        private readonly LocalAuthorizationProvider _local = new();

        public bool CanReadProfile(Principal p, ConnectionProfile profile) => _local.CanReadProfile(p, profile);
        public bool CanMutateProfile(Principal p, ConnectionProfile profile) => _local.CanMutateProfile(p, profile);
        public StringSet CapabilitiesFor(Principal p) => _local.CapabilitiesFor(p);

        public bool HasCapability(Principal p, string capability) => _local.HasCapability(p, capability);

        public bool IsAdmin(Principal p) => _local.IsAdmin(p);

        public bool IsOwner(Principal p, SessionDefinition session) => _local.IsOwner(p, session);

        public bool CanReadSession(Principal p, SessionDefinition session) => true;

        public bool CanReadRecording(Principal p, SessionDefinition session) => true;

        public bool CanCreateSession(Principal p) => true;

        public bool CanMutateSession(Principal p, SessionDefinition session, string action) => true;

        public string ResolveBrowserRole(Principal p, SessionDefinition session) => "operator";
    }

    [Fact]
    public async Task A_lease_is_released_by_its_holder_the_sessions_owner_or_an_admin()
    {
        foreach (var row in Rows("security_identity_golden.json", "hijack_lease", 10))
        {
            var name = Text(row, "name");
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Sessions =
                [
                    new SessionDefinition { SessionId = "s1", Visibility = "public", Owner = Text(row, "session_owner"), TenantId = Text(row, "tenant") },
                ],
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, authz: new AuthorizationService(new MayHijack())),
            });
            s.Hub.Conn.RegisterWorker("s1", new RecordingWorker());
            s.Hub.Router.SetInputMode("s1", "hijack");
            var acquirer = Text(row, "acquired_by");
            string hijackId;
            if (acquirer is null)
            {
                hijackId = "ab";
                Assert.True((await s.Hub.TryAcquireRestHijackAsync("s1", "op", 60, hijackId, s.Hub.Clock.Monotonic())).Ok);
            }
            else
            {
                using var holder = s.Http(s.TokenFor(acquirer, Text(row, "tenant"), "operator"));
                var (_, lease) = await SendAsync(holder, "POST", "/worker/s1/hijack/acquire", "{}");
                hijackId = lease.GetProperty("hijack_id").GetString()!;
            }

            using var http = s.Http(s.TokenFor(Text(row, "requester")!, Text(row, "requester_tenant"), row.GetProperty("admin").GetBoolean() ? "admin" : "operator"));
            var (status, body) = await SendAsync(http, "POST", $"/worker/s1/hijack/{hijackId}/release");
            Assert.Equal((name, row.GetProperty("status").GetInt32()), (name, status));
            if (status == 403)
            {
                // Whoever is of another tenant does not get as far as the lease.
                if (Text(row, "requester_tenant") == "acme") Assert.Equal("Not the lease owner.", body.GetProperty("error").GetString());
                Assert.NotNull(s.Hub.GetRestSession("s1", hijackId));
            }
        }
    }

    /// <summary>Reads who holds the lease at the moment its state is broadcast.</summary>
    private sealed class Watcher(TermHub hub) : IWorkerWs
    {
        public List<string?> Holders { get; } = [];

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            if (payload.Contains("\"hijack_state\"", StringComparison.Ordinal))
            {
                Holders.Add(hub.Registry.Get("demo")?.HijackSession?.AcquiredBy);
            }

            return Task.CompletedTask;
        }
    }

    [Fact]
    public async Task A_lease_has_its_owner_before_anybody_hears_of_it()
    {
        await using var s = await C100Server.StartAsync();
        s.Hub.Conn.RegisterWorker("demo", new RecordingWorker());
        s.Hub.Router.SetInputMode("demo", "hijack");
        var watcher = new Watcher(s.Hub);
        s.Hub.Conn.RegisterBrowser("demo", watcher, "admin");
        watcher.Holders.Clear();
        using var http = s.Http(s.AdminToken);
        Assert.Equal(200, (await SendAsync(http, "POST", "/worker/demo/hijack/acquire", "{}")).Status);
        Assert.NotEmpty(watcher.Holders);
        Assert.All(watcher.Holders, holder => Assert.Equal("/admin", holder));
    }
}
