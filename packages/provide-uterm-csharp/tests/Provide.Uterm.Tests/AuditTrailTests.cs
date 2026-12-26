//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Text.Json;
using Provide.Uterm.Audit;
using Provide.Uterm.Auth;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using Provide.Uterm.Tests.Server;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What leaves an audit record, and what is in it: against testdata/reports_golden.json
/// and testdata/fanout_routes_golden.json, copies of the TypeScript corpora that
/// gen_reports_golden.py and gen_fanout_routes_golden.py record from Python.
/// </summary>
public sealed class AuditTrailTests
{
    private const string Loopback = "127.0.0.1";

    /// <summary>A server, and what it recorded since it was last asked.</summary>
    private sealed class Audited(C100Server server, ConcurrentQueue<IReadOnlyDictionary<string, object?>> records, string? tenant) : IAsyncDisposable
    {
        internal C100Server Server => server;

        internal HttpClient Http { get; } = server.Http(server.TokenFor("root", tenant, "admin"));

        internal static async Task<Audited> StartAsync(
            Action<UtermServerConfig>? configure = null, IClock? hubClock = null, string? tenant = null)
        {
            var records = new ConcurrentQueue<IReadOnlyDictionary<string, object?>>();
            var trail = new AuditTrail { OnAction = records.Enqueue };
            return new Audited(
                await C100Server.StartAsync(new C100Server.Options
                {
                    Configure = configure, Clock = hubClock, Deps = (cfg, hub) => C100Server.Default(cfg, hub, audit: trail),
                }),
                records,
                tenant);
        }

        internal async Task<(int Status, JsonElement Body, JsonElement Records)> DoAsync(string method, string path, string? body = null)
        {
            records.Clear();
            using var request = new HttpRequestMessage(new HttpMethod(method), path) { Content = body is null ? null : new StringContent(body, null, "application/json") };
            using var response = await Http.SendAsync(request);
            var answer = await response.Content.ReadAsStringAsync();
            return (
                (int)response.StatusCode,
                answer.Length > 0 ? JsonElement.Parse(answer) : default,
                JsonSerializer.SerializeToElement(records));
        }

        public async ValueTask DisposeAsync()
        {
            Http.Dispose();
            await server.DisposeAsync();
        }
    }

    private static void AssertSame(string name, object expected, JsonElement actual) => Assert.True(
        JsonElement.DeepEquals(JsonSerializer.SerializeToElement(expected), actual),
        $"{name}: expected {JsonSerializer.Serialize(expected)}, got {actual}");

    private static object Recorded(
        string action, string sessionId, object detail, string? tenant = null, string? sessionTenant = null) =>
        new { action, principal = "root", tenant_id = tenant, session_id = sessionId, session_tenant_id = sessionTenant, source_ip = Loopback, detail };

    [Fact]
    public async Task A_new_owner_is_recorded_with_the_old_one()
    {
        var rows = Rows("reports_golden.json", "owner_changes", 7);
        for (var i = 0; i < rows.Count; i++)
        {
            await using var s = await Audited.StartAsync(cfg => cfg.Sessions = [new SessionDefinition { SessionId = "s1", Owner = "ada" }]);
            var (status, _, records) = await s.DoAsync("PATCH", "/api/sessions/s1", rows[i].GetProperty("body").GetRawText());
            Assert.Equal((i, rows[i].GetProperty("status").GetInt32()), (i, status));
            AssertSame(
                $"row {i}",
                rows[i].GetProperty("records").EnumerateArray().Select(record => new
                {
                    action = record.GetProperty("action"),
                    principal = record.GetProperty("principal"),
                    tenant_id = record.GetProperty("tenant_id"),
                    session_id = record.GetProperty("session_id"),
                    session_tenant_id = record.GetProperty("session_tenant_id"),
                    source_ip = Loopback,
                    detail = record.GetProperty("detail"),
                }),
                records);
        }
    }

    /// <summary>A clock that can break, and with it what the hub does next.</summary>
    private sealed class BreakingClock : IClock
    {
        private readonly RealClock _clock = new();

        internal bool Broken { get; set; }

        public double Monotonic() => _clock.Monotonic();

        public double Wall() => Broken ? throw new InvalidOperationException("the clock broke") : _clock.Wall();

        public Task SleepAsync(double seconds, CancellationToken cancellationToken = default) => _clock.SleepAsync(seconds, cancellationToken);
    }

    /// <summary>The owner is the new one, also when what the request still had to do failed.</summary>
    [Fact]
    public async Task A_new_owner_is_recorded_when_the_rest_of_the_request_fails()
    {
        var clock = new BreakingClock();
        await using var s = await Audited.StartAsync(cfg => cfg.Sessions[0].InputMode = InputModes.Open, clock);
        s.Server.Hub.Conn.RegisterWorker(C100Server.Session, new RecordingWorker());
        clock.Broken = true;
        var (status, _, records) = await s.DoAsync("PATCH", "/api/sessions/demo", """{"owner":"eve","input_mode":"hijack"}""");
        Assert.Equal(500, status);
        Assert.Equal("session.owner_change", Text(Assert.Single(records.EnumerateArray()), "action"));
    }

    [Fact]
    public async Task Every_change_to_a_group_is_recorded()
    {
        var golden = Golden("fanout_routes_golden.json", "audit").EnumerateArray().ToList();
        Assert.Equal(8, golden.Count);
        await using var s = await Audited.StartAsync(cfg => cfg.Sessions[^1].TenantId = "acme", tenant: "acme");
        s.Server.Hub.Conn.RegisterWorker(C100Server.Session, new RecordingWorker());
        var other = """{"grantee":"intruder@example.org"}""";
        var id = "";
        var said = new List<object>();
        foreach (var (method, path, body) in new[]
                 {
                     ("POST", "", """{"worker_ids":["demo"],"quiesce_ms":1}"""),
                     ("POST", "", """{"worker_ids":["demo"],"quiesce_ms":1,"name":"prod fleet"}"""),
                     ("POST", "/send", """{"data":"uptime\\r"}"""),
                     ("POST", "/send", "{}"),
                     ("POST", "/grants", other),
                     ("POST", "/grants", "{}"),
                     ("DELETE", "", null),
                 })
        {
            var (_, answer, records) = await s.DoAsync(method, "/api/fanout/groups" + (id.Length > 0 && (path.Length > 0 || body is null) ? "/" + id + path : ""), body);
            if (path.Length == 0 && body is not null) id = Text(answer, "group_id")!;
            var record = Assert.Single(records.EnumerateArray());
            var detail = record.GetProperty("detail").EnumerateObject().ToDictionary(field => field.Name, field => field.Value.GetString());
            Assert.Equal(id, detail["group_id"]);
            detail["group_id"] = "<uuid>";
            if (detail.ContainsKey("send_id"))
            {
                Assert.Equal(Text(answer, "send_id"), detail["send_id"]);
                detail["send_id"] = "send-1";
            }

            said.Add(new { @event = Text(record, "action"), principal = "operator@example.org", tenant_id = Text(record, "tenant_id"), detail });
        }

        AssertSame("the records", golden[..7], JsonSerializer.SerializeToElement(said));

        (_, var group, _) = await s.DoAsync("POST", "/api/fanout/groups", """{"worker_ids":["demo"],"quiesce_ms":1}""");
        var rows = Rows("fanout_routes_golden.json", "audit_commands", 6);
        foreach (var row in rows.Append(JsonSerializer.SerializeToElement(new { data = new string('x', 300), command = Text(golden[7].GetProperty("detail"), "command") })))
        {
            var (_, _, records) = await s.DoAsync(
                "POST", $"/api/fanout/groups/{Text(group, "group_id")}/send", JsonSerializer.Serialize(new { data = Text(row, "data") }));
            Assert.Equal(Text(row, "command"), Text(Assert.Single(records.EnumerateArray()).GetProperty("detail"), "command"));
        }
    }

    [Fact]
    public async Task Every_session_that_comes_or_goes_is_recorded()
    {
        await using var s = await Audited.StartAsync();
        var (_, _, records) = await s.DoAsync("POST", "/api/sessions", """{"session_id":"s1","owner":"ada"}""");
        AssertSame("create", new[] { Recorded("session.create", "s1", new { }) }, records);

        (_, var annotated, records) = await s.DoAsync(
            "POST", "/api/sessions/s1/annotate", """{"label":"l","description":"password=hunter2 here","severity":"warning"}""");
        Assert.True(annotated.TryGetProperty("seq", out _));
        AssertSame(
            "annotate",
            new[]
            {
                Recorded("session.annotate", "s1", new
                {
                    label = "l", description = "[PASSWORD_REDACTED] here", severity = "warning", source = "agent", principal = "root",
                }),
            },
            records);

        (_, _, records) = await s.DoAsync("DELETE", "/api/sessions/s1");
        AssertSame("delete", new[] { Recorded("session.delete", "s1", new { }) }, records);
        (var status, _, records) = await s.DoAsync("DELETE", "/api/sessions/s1");
        Assert.Equal((404, 0), (status, records.GetArrayLength()));

        (_, var connected, records) = await s.DoAsync("POST", "/api/connect", """{"connector_type":"shell","password":"hunter2"}""");
        AssertSame(
            "quick connect",
            new[] { Recorded("session.create", Text(connected, "session_id")!, new { connector_type = "shell", ephemeral = true }) },
            records);

        foreach (var id in new[] { "b1", "b2" }) await s.DoAsync("POST", "/api/sessions", $$"""{"session_id":"{{id}}"}""");
        (_, _, records) = await s.DoAsync("DELETE", "/api/sessions", """{"filter":{"state":"nonsense"}}""");
        Assert.Equal(0, records.GetArrayLength());
        var all = s.Server.Deps.Registry.ListWithDefinitions().Select(item => item.Status!.SessionId).ToList();
        (_, _, records) = await s.DoAsync("DELETE", "/api/sessions", """{"filter":{}}""");
        AssertSame("bulk delete", new[] { Recorded("session.bulk_delete", string.Join(',', all), new { count = all.Count, filter = new { } }) }, records);

        // An admin of the whole server deletes those of several tenants, each with a record of its own.
        await using var several = await Audited.StartAsync(cfg => cfg.Sessions =
        [
            new SessionDefinition { SessionId = "c1", TenantId = "acme" },
            new SessionDefinition { SessionId = "c2" },
            new SessionDefinition { SessionId = "c3", TenantId = "acme" },
        ]);
        (_, _, records) = await several.DoAsync("DELETE", "/api/sessions", """{"filter":{}}""");
        AssertSame(
            "bulk delete of several",
            new[]
            {
                Recorded("session.bulk_delete", "c1,c3", new { count = 2, filter = new { } }, sessionTenant: "acme"),
                Recorded("session.bulk_delete", "c2", new { count = 1, filter = new { } }),
            },
            records);
    }

    [Fact]
    public async Task Every_key_tunnel_and_viewer_that_comes_or_goes_is_recorded()
    {
        await using var s = await Audited.StartAsync(
            cfg =>
            {
                cfg.Auth.ApiKeysEnabled = true;
                cfg.Sessions[^1].TenantId = "acme";
            },
            tenant: "acme");
        var (_, key, records) = await s.DoAsync("POST", "/api/keys", """{"name":"ci","scopes":["viewer"]}""");
        AssertSame("key", new[] { Recorded("api_key.create", "", new { key_id = Text(key, "key_id"), name = "ci", tenant_id = "acme" }, "acme") }, records);
        (_, _, records) = await s.DoAsync("DELETE", "/api/keys/" + Text(key, "key_id"));
        AssertSame("key revoked", new[] { Recorded("api_key.revoke", "", new { key_id = Text(key, "key_id"), tenant_id = "acme" }, "acme") }, records);

        (_, var tunnel, records) = await s.DoAsync("POST", "/api/tunnels", """{"tunnel_type":"http","ttl_s":120}""");
        var id = Text(tunnel, "tunnel_id")!;
        AssertSame("tunnel", new[] { Recorded("tunnel.create", id, new { tunnel_type = "http", ttl_s = 120 }, "acme", "acme") }, records);
        (_, _, records) = await s.DoAsync("POST", $"/api/tunnels/{id}/tokens/rotate");
        AssertSame("rotated", new[] { Recorded("tunnel.tokens.rotate", id, new { }, "acme", "acme") }, records);
        (_, _, records) = await s.DoAsync("DELETE", $"/api/tunnels/{id}/tokens");
        AssertSame("revoked", new[] { Recorded("tunnel.tokens.revoke", id, new { }, "acme", "acme") }, records);

        foreach (var (body, subject) in new[] { ((string?)null, (string?)null), ("""{"subject":"share:demo:x"}""", "share:demo:x") })
        {
            (var status, var revoked, records) = await s.DoAsync("POST", "/api/sessions/demo/viewers/revoke", body);
            Assert.Equal(200, status);
            var detail = new Dictionary<string, object?> { ["closed"] = 0, ["revoked_at"] = revoked.GetProperty("revoked_at") };
            if (subject is not null) detail["subject"] = subject;
            AssertSame("viewers", new[] { Recorded("session.viewers.revoke", "demo", detail, "acme", "acme") }, records);
        }
    }

    /// <summary>Who came in and who did not, and never with what they said to prove it.</summary>
    [Fact]
    public async Task Every_caller_is_recorded()
    {
        var records = new List<IReadOnlyDictionary<string, object?>>();
        var trail = new AuditTrail { OnAction = records.Add };
        async Task<string> TriedAsync(AuthConfig auth, Dictionary<string, string> headers, ApiKeyStore? keys = null)
        {
            records.Clear();
            var request = new AuthRequest { SourceIp = "203.0.113.7" };
            foreach (var (name, value) in headers) request.Headers[name] = value;
            await new LocalIdentityProvider(auth, keys) { Audit = trail }.AuthenticateAsync(request);
            return string.Join('|', records.Select(record => $"{record["action"]} {record["tenant_id"]}/{record["principal"]} {JsonSerializer.Serialize(record["detail"])}"));
        }

        var header = new AuthConfig { Mode = "header", TrustedProxyIps = ["203.0.113.9"] };
        Assert.Equal(
            """auth.failure / {"method":"header","reason":"untrusted_source","source_ip":"203.0.113.7"}""", await TriedAsync(header, []));
        header.TrustedProxyIps = [];
        Assert.Equal("", await TriedAsync(header, []));

        await using var server = await C100Server.StartAsync();
        Assert.Equal(
            "auth.success acme/ada {}", await TriedAsync(server.Config.Auth, new() { ["authorization"] = "Bearer " + server.TokenFor("ada", "acme", "viewer") }));
        Assert.Equal(
            """auth.failure / {"error":"SecurityTokenMalformedException"}""",
            await TriedAsync(server.Config.Auth, new() { ["authorization"] = "Bearer not-a-token" }));

        header.ApiKeysEnabled = true;
        var keys = new ApiKeyStore();
        Assert.Equal("""auth.failure / {"method":"api_key"}""", await TriedAsync(header, new() { ["x-api-key"] = "unknown" }, keys));
        foreach (var (scope, tenant, said) in new[]
                 {
                     ("viewer", "", """auth.failure / {"method":"api_key","key_id":"ID","reason":"missing_or_invalid_tenant"}"""),
                     ("janitor", "acme", """auth.failure / {"method":"api_key","key_id":"ID","reason":"unrecognized_or_empty_scope"}"""),
                     ("viewer", "acme", """auth.success acme/ID {"method":"api_key"}"""),
                 })
        {
            var (raw, key) = keys.Create("k", StringSet.Of(scope), null, tenant);
            Assert.Equal(said.Replace("ID", key.KeyId, StringComparison.Ordinal), await TriedAsync(header, new() { ["x-api-key"] = raw }, keys));
        }

        records.Clear();
        var webhook = new AuthConfig { WebhookIdpUrl = "http://user:hunter2@127.0.0.1:1/idp", WebhookIdpSecret = "s" }; // pragma: allowlist secret
        await new WebhookIdentityProvider(webhook) { Audit = trail }.AuthenticateAsync(new AuthRequest());
        var failed = Assert.Single(records);
        var detail = Assert.IsType<Dictionary<string, object?>>(failed["detail"]);
        Assert.Equal("auth.webhook_idp_failure", failed["action"]);
        Assert.Equal(["error", "url"], detail.Keys.Order());
        Assert.DoesNotContain("hunter2", JsonSerializer.Serialize(detail), StringComparison.Ordinal);
        Assert.NotEmpty((string)detail["error"]!);
    }
}
