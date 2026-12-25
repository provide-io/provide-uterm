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

namespace Provide.Uterm.Tests;

/// <summary>
/// What the HTTP routes accept, refuse and show, over a socket, against copies of
/// the TypeScript corpora that gen_security_*_golden.py, gen_approvals_golden.py
/// and gen_fanout_routes_golden.py record from Python.
/// </summary>
public sealed class ServerIntegrationSecurityGoldenTests
{
    private static JsonElement Golden(string file, string section) =>
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo(file))).RootElement.GetProperty(section);

    private static List<JsonElement> Rows(string file, string section, int count)
    {
        var rows = Golden(file, section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string? Text(JsonElement row, string key) => row.GetProperty(key).GetString();

    /// <summary>As the recorder sends it: the body's exact bytes, and no length declared.</summary>
    private static HttpRequestMessage Request(string method, string path, string? body) => new(new HttpMethod(method), path)
    {
        Content = body is null ? null : new StreamContent(new MemoryStream(Encoding.UTF8.GetBytes(body))),
        Headers = { TransferEncodingChunked = body is null ? null : true },
    };

    private static async Task<(int Status, JsonElement Body)> SendAsync(
        HttpClient http, string method, string path, string? body = null)
    {
        using var response = await http.SendAsync(Request(method, path, body), HttpCompletionOption.ResponseHeadersRead);
        // A stream that is accepted never ends by itself.
        return response.Content.Headers.ContentType?.MediaType == "text/event-stream"
            ? ((int)response.StatusCode, default)
            : ((int)response.StatusCode, await C100Server.ReadJsonAsync(response));
    }

    private static string? Detail(JsonElement body) =>
        body.ValueKind == JsonValueKind.Object && body.TryGetProperty("detail", out var detail) ? detail.GetString() : null;

    [Fact]
    public async Task A_request_no_handler_can_use_is_refused_and_changes_nothing()
    {
        foreach (var row in Rows("security_requests_golden.json", "unusable", 27))
        {
            var name = Text(row, "name");
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Sessions = [new SessionDefinition { SessionId = "s1", Visibility = "public" }],
            });
            using var http = s.Http(s.AdminToken);
            var (status, body) = await SendAsync(http, Text(row, "method")!, Text(row, "path")!, Text(row, "body"));
            Assert.Equal((name, row.GetProperty("status").GetInt32(), Text(row, "detail")), (name, status, Detail(body)));
            Assert.Equal(
                (name, string.Join(',', row.GetProperty("sessions").EnumerateArray())),
                (name, string.Join(',', s.Deps.Registry.ListWithDefinitions().Select(item => item.Definition.SessionId))));
        }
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
        Assert.Equal((200, 0), await DeleteAsync("""{"filter": {"older_than_s": 3600}}"""));
        Assert.Equal((200, 1), await DeleteAsync("""{"filter": {"older_than_s": 0, "state": "stopped", "state": "stopped"}}"""));
        Assert.False(s.Deps.Registry.TryGetDefinition("stopped", out _));
        Assert.True(s.Deps.Registry.TryGetDefinition("running", out _));
        Assert.Equal((200, s.Deps.Registry.ListWithDefinitions().Count), await DeleteAsync("{}"));
        Assert.Empty(s.Deps.Registry.ListWithDefinitions());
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
            Assert.False(profile.TryGetProperty("port", out _));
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
        Assert.Equal(port, stored.TryGetProperty("port", out var kept) ? kept.GetInt32() : null);
    }

    [Fact]
    public async Task Nobody_decides_their_own_command_either_way()
    {
        foreach (var row in Rows("approvals_golden.json", "decisions", 4))
        {
            await using var s = await C100Server.StartAsync();
            s.Hub.Conn.RegisterWorker("demo", new RecordingWorker());
            var browser = new RecordingBrowser();
            s.Hub.Conn.RegisterBrowser("demo", browser, "admin", principalSubjectId: Text(row, "submitter"));
            await s.Hub.Conn.ActivateBrowserBroadcastsAsync("demo", browser);
            s.Hub.Router.SetInputMode("demo", "hijack");
            Assert.True(s.Hub.Lease.TryAcquireWs("demo", browser).Ok);
            var parked = await s.Hub.ParkBrowserForApprovalAsync(
                "demo", browser, "ls", new PolicyDecision { Action = PolicyActions.Hold, TimeoutS = 60 });
            var id = parked.RequestId!;
            using var http = s.Http(s.Token(Text(row, "decider")!, "admin"));
            var (status, body) = await SendAsync(http, "POST", $"/api/approvals/{id}/{Text(row, "decision")}");
            Assert.Equal((row.GetRawText(), row.GetProperty("http_status").GetInt32()), (row.GetRawText(), status));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("body"), body), body.GetRawText());
            Assert.Equal(Text(row, "status_after"), s.Hub.Approvals.Get(id)!.Status.ToString().ToLowerInvariant());
        }
    }

    /// <summary>Lets everybody hijack, as an authorization webhook can, so that only the lease decides.</summary>
    private sealed class MayHijack : IAuthorizationProvider
    {
        private readonly LocalAuthorizationProvider _local = new();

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
        foreach (var row in Rows("security_identity_golden.json", "hijack_lease", 5))
        {
            var name = Text(row, "name");
            await using var s = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg => cfg.Sessions =
                [
                    new SessionDefinition { SessionId = "s1", Visibility = "public", Owner = Text(row, "session_owner") },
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
                using var holder = s.Http(s.Token(acquirer, "operator"));
                var (_, lease) = await SendAsync(holder, "POST", "/worker/s1/hijack/acquire", "{}");
                hijackId = lease.GetProperty("hijack_id").GetString()!;
            }

            using var http = s.Http(s.Token(Text(row, "requester")!, row.GetProperty("admin").GetBoolean() ? "admin" : "operator"));
            var (status, body) = await SendAsync(http, "POST", $"/worker/s1/hijack/{hijackId}/release");
            Assert.Equal((name, row.GetProperty("status").GetInt32()), (name, status));
            if (status == 403)
            {
                Assert.Equal("Not the lease owner.", body.GetProperty("error").GetString());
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
        Assert.All(watcher.Holders, holder => Assert.Equal("admin", holder));
    }

    // This port has no output policy, so of the four rows the one without a policy applies.
    [Fact]
    public async Task Without_an_output_policy_a_lease_holder_reads_the_screen_as_it_is()
    {
        var row = Rows("security_output_golden.json", "hijack_snapshot", 4)
            .Single(r => r.GetProperty("policy").ValueKind == JsonValueKind.Null);
        await using var s = await C100Server.StartAsync();
        s.Hub.Conn.RegisterWorker("demo", new RecordingWorker());
        s.Hub.Router.SetInputMode("demo", "hijack");
        using var http = s.Http(s.AdminToken);
        var (_, lease) = await SendAsync(http, "POST", "/worker/demo/hijack/acquire", "{}");
        s.Hub.Registry.Get("demo")!.LastSnapshot =
            row.GetProperty("stored").Deserialize<Dictionary<string, object?>>();
        var (_, body) = await SendAsync(http, "GET", $"/worker/demo/hijack/{lease.GetProperty("hijack_id").GetString()}/snapshot");
        Assert.Equal(Text(row.GetProperty("snapshot"), "screen"), Text(body.GetProperty("snapshot"), "screen"));
    }
}
