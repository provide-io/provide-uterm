//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What a session may be created with and changed to. The refusals are those of
/// Python's <c>SessionRegistry</c>: <c>create_session</c> and <c>update_session</c>.
/// </summary>
public sealed class SessionFieldsTests
{
    private static async Task<(HttpStatusCode Status, JsonElement Body)> SendAsync(HttpClient http, HttpMethod method, string path, string body)
    {
        using var request = new HttpRequestMessage(method, path) { Content = new StringContent(body, Encoding.UTF8, "application/json") };
        using var answer = await http.SendAsync(request);
        return (answer.StatusCode, await C100Server.ReadJsonAsync(answer));
    }

    private static Task<C100Server> StartAsync(string kind = "shell") => C100Server.StartAsync(new()
    {
        Configure = config => config.Sessions[^1].ConnectorType = kind,
        Deps = (cfg, hub) => C100Server.Default(cfg, hub, recording: new InMemoryStore()),
    });

    private sealed class ExternalWorker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task External_recording_uses_the_active_definition_and_omits_the_live_repaint(bool policy)
    {
        const string id = C100Server.Session;
        const string key = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
        var store = new InMemoryStore();
        await using var server = await C100Server.StartAsync(new()
        {
            Configure = config =>
            {
                config.Sessions[^1].ConnectorType = "external";
                config.Sessions[^1].RecordingEnabled = true;
                config.Recording.RedactSensitive = true;
            },
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, recording: store),
            Hub = cfg => cfg.OutputPolicyGate = policy ? new Provide.Uterm.Server.DefaultRulesOutputPolicyGate() : null,
        });
        var worker = new ExternalWorker();
        Assert.True(server.Hub.Conn.RegisterWorker(id, worker));
        Assert.True(await server.Server.ProcessWorkerChunkAsync(id, worker, new DataChunk("line " + key)));
        Assert.True(await server.Server.ProcessWorkerChunkAsync(id, worker, new ControlChunk(new()
        {
            ["type"] = "snapshot", ["screen"] = key, ["ansi_repaint"] = "\x1b[31mred",
        })));
        var snapshot = server.Hub.Router.GetLastSnapshot(id);
        Assert.NotNull(snapshot);
        Assert.Equal(!policy, snapshot.ContainsKey("ansi_repaint"));
        var entries = await store.GetEntriesAsync(id, new());
        Assert.Contains(entries, entry => entry["event"] is "term");
        Assert.Contains(entries, entry => entry["event"] is "read");
        Assert.DoesNotContain(key, JsonSerializer.Serialize(entries));
        Assert.DoesNotContain("ansi_repaint", JsonSerializer.Serialize(entries));
        server.Deps.Registry.PatchSession(id, def => def.RecordingEnabled = false);
        Assert.True(await server.Server.ProcessWorkerChunkAsync(id, worker, new DataChunk("ignored")));
        Assert.Equal(entries.Count, (await store.GetEntriesAsync(id, new())).Count);
    }

    [Fact]
    public async Task External_session_reports_the_worker_without_spawning_or_stopping_it()
    {
        await using var server = await StartAsync();
        using var http = server.Http(server.AdminToken);
        const string path = "/api/sessions/guest";
        var (status, plain) = await SendAsync(http, HttpMethod.Post, "/api/sessions",
            """{"session_id":"guest","connector_type":"external","auto_start":true,"input_mode":"open"}""");
        Assert.Equal(HttpStatusCode.OK, status);
        Assert.Equal("hijack", Text(plain, "input_mode"));
        Assert.False(plain.GetProperty("auto_start").GetBoolean());
        var (bad, _) = await SendAsync(http, HttpMethod.Patch, path, """{"connector_config":{"command":"no"}}""");
        Assert.Equal(HttpStatusCode.UnprocessableEntity, bad);
        var (_, updated) = await SendAsync(http, HttpMethod.Patch, path, """{"auto_start":true,"input_mode":"open"}""");
        Assert.Equal("hijack", Text(updated, "input_mode"));
        Assert.False(updated.GetProperty("auto_start").GetBoolean());
        var (_, offline) = await SendAsync(http, HttpMethod.Post, path + "/connect", "{}");
        Assert.False(offline.GetProperty("connected").GetBoolean());
        var worker = new ExternalWorker();
        Assert.True(server.Hub.Conn.RegisterWorker("guest", worker));
        foreach (var route in new[] { "/worker/guest/input_mode", path + "/mode" })
        {
            var (result, effective) = await SendAsync(http, HttpMethod.Post, route, """{"input_mode":"open"}""");
            Assert.Equal(HttpStatusCode.OK, result);
            Assert.Equal("hijack", Text(effective, "input_mode"));
            Assert.Equal("hijack", server.Hub.Registry.Get("guest")?.InputMode);
        }
        foreach (var action in new[] { "connect", "restart", "disconnect" })
        {
            var (_, actual) = await SendAsync(http, HttpMethod.Post, path + "/" + action, "{}");
            Assert.True(actual.GetProperty("connected").GetBoolean());
            Assert.Equal("running", Text(actual, "lifecycle_state"));
            Assert.Same(worker, server.Hub.Registry.Get("guest")?.WorkerWs);
        }
        Assert.True(server.Hub.Conn.DisconnectWorker("guest"));
        var (_, gone) = await SendAsync(http, HttpMethod.Post, path + "/disconnect", "{}");
        Assert.Equal("stopped", Text(gone, "lifecycle_state"));
    }

    [Theory]
    [InlineData("""{"session_id":"_new","connector_type":"external"}""", "invalid external session id")]
    [InlineData("""{"session_id":"new","connector_type":"external","connector_config":{"command":"no"}}""", "external sessions do not accept connector_config")]
    [InlineData("""{}""", "session_id is required")]
    [InlineData("""{"session_id": null}""", "session_id is required")]
    [InlineData("""{"session_id": "a b"}""", "session_id must match ^[\\w\\-]+$, got: 'a b'")]
    [InlineData("""{"session_id": "new", "connector_type": "carrier-pigeon"}""", "connector_type must be one of ['pty', 'pty_capture', 'shell', 'ssh', 'telnet', 'ushell', 'websocket'], got: 'carrier-pigeon'")]
    [InlineData("""{"session_id": "new", "connector_config": []}""", "connector_config must be an object")]
    [InlineData("""{"session_id": "new", "tags": "a"}""", "tags must be a list of strings")]
    [InlineData("""{"session_id": "new", "input_mode": "closed"}""", "input_mode must be 'open' or 'hijack', got: 'closed'")]
    [InlineData("""{"session_id": "new", "visibility": "Private"}""", "visibility must be 'public', 'operator', or 'private', got: 'Private'")]
    [InlineData("""{"session_id": "new", "visibility": null}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"session_id": "new", "visibility": true}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"session_id": "new", "visibility": 5}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"session_id": "new", "presence": "true"}""", "presence must be a boolean")]
    [InlineData("""{"session_id": "new", "presence": 1}""", "presence must be a boolean")]
    [InlineData("""{"session_id": "new", "keystroke_replay_confirm": null}""", "keystroke_replay_confirm must be a boolean")]
    [InlineData("""{"session_id": "new", "keystroke_replay_confirm": "false"}""", "keystroke_replay_confirm must be a boolean")]
    [InlineData("""{"session_id": "new", "auto_transfer_idle_s": -1}""", "auto_transfer_idle_s must be a non-negative integer")]
    [InlineData("""{"session_id": "new", "auto_transfer_idle_s": 1.5}""", "auto_transfer_idle_s must be a non-negative integer")]
    [InlineData("""{"session_id": "new", "auto_transfer_idle_s": true}""", "auto_transfer_idle_s must be a non-negative integer")]
    [InlineData("""{"session_id": "new", "auto_transfer_idle_s": "30"}""", "auto_transfer_idle_s must be a non-negative integer")]
    [InlineData("""{"session_id": "new", "auto_transfer_idle_s": 9223372036854775808}""", "auto_transfer_idle_s must be a non-negative integer")]
    [InlineData("""{"session_id": "new", "keystroke_queue": "automatic"}""", "keystroke_queue must be 'display' or 'replay'")]
    [InlineData("""{"session_id": "new", "keystroke_queue": null}""", "keystroke_queue must be 'display' or 'replay'")]
    public async Task A_session_no_registry_can_hold_is_not_created(string body, string detail)
    {
        await using var server = await StartAsync();
        using var http = server.Http(server.AdminToken);
        var (status, answer) = await SendAsync(http, HttpMethod.Post, "/api/sessions", body);
        Assert.Equal((HttpStatusCode.UnprocessableEntity, detail), (status, answer.GetProperty("detail").GetString()));
        Assert.False(server.Deps.Registry.TryGetDefinition("new", out _));
    }

    [Fact]
    public async Task A_session_is_created_as_it_was_asked_for()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            Configure = c => c.Security.DefaultSessionVisibility = "private",
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, recording: new InMemoryStore()),
        });
        using var http = server.Http(server.AdminToken);
        var (status, plain) = await SendAsync(http, HttpMethod.Post, "/api/sessions", """{"session_id": "plain"}""");
        Assert.Equal(HttpStatusCode.OK, status);
        Assert.Equal(
            ("plain", "plain", "shell", "open", "private", "stopped", false),
            (Text(plain, "session_id"), Text(plain, "display_name"), Text(plain, "connector_type"), Text(plain, "input_mode"),
                Text(plain, "visibility"), Text(plain, "lifecycle_state"), plain.GetProperty("auto_start").GetBoolean()));
        Assert.Equal(JsonValueKind.Null, plain.GetProperty("owner").ValueKind);

        var (_, full) = await SendAsync(http, HttpMethod.Post, "/api/sessions", """
            {"session_id": "full", "display_name": "Full", "connector_type": "ushell", "connector_config": {"a": 1}, "input_mode": "hijack",
             "auto_start": true, "tags": ["t"], "recording_enabled": true, "owner": "bob", "visibility": "operator", "ephemeral": 1}
            """);
        Assert.Equal(
            ("Full", "ushell", "hijack", "operator", "bob", "running", true, true, true),
            (Text(full, "display_name"), Text(full, "connector_type"), Text(full, "input_mode"), Text(full, "visibility"), Text(full, "owner"),
                Text(full, "lifecycle_state"), full.GetProperty("auto_start").GetBoolean(), full.GetProperty("connected").GetBoolean(),
                full.GetProperty("recording_enabled").GetBoolean()));
        Assert.True(server.Deps.Registry.TryGetDefinition("full", out var def));
        Assert.True(def.Ephemeral);
        Assert.Equal("""{"a":1}""", JsonSerializer.Serialize(def.ConnectorConfig));
        Assert.Equal("hijack", server.Hub.Registry.Get("full")!.InputMode);
        Assert.NotEmpty(await server.Deps.Recording!.GetEntriesAsync("full", new Query { Limit = 10 }));

        var (taken, conflict) = await SendAsync(http, HttpMethod.Post, "/api/sessions", """{"session_id": "full"}""");
        Assert.Equal((HttpStatusCode.Conflict, "session already exists: full"), (taken, Text(conflict, "detail")));
    }

    [Theory]
    [InlineData("""{"session_id": "mine"}""", 200)]
    [InlineData("""{"session_id": "mine", "owner": "oscar"}""", 200)]
    [InlineData("""{"session_id": "mine", "owner": "admin"}""", 403)]
    public async Task Whoever_is_no_admin_creates_sessions_of_their_own(string body, int expected)
    {
        await using var server = await StartAsync();
        using var http = server.Http(server.Token("oscar", "operator"));
        var (status, answer) = await SendAsync(http, HttpMethod.Post, "/api/sessions", body);
        Assert.Equal(expected, (int)status);
        Assert.Equal(expected == 200 ? "oscar" : "owner must match authenticated subject", Text(answer, expected == 200 ? "owner" : "detail"));
    }

    [Theory]
    [InlineData("""{"visibility": "secret"}""", "Value error, invalid visibility for demo: 'secret'")]
    [InlineData("""{"visibility": null}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"input_mode": "closed"}""", "Value error, invalid input_mode for demo: closed")]
    [InlineData("""{"input_mode": 3, "visibility": "secret"}""", "input_mode must be 'open' or 'hijack'")]
    [InlineData("""{"display_name": 5}""", "Input should be a valid string")]
    [InlineData("""{"auto_start": "perhaps"}""", "Input should be a valid boolean, unable to interpret input")]
    [InlineData("""{"auto_start": null}""", "Input should be a valid boolean")]
    [InlineData("""{"recording_enabled": 2}""", "Input should be a valid boolean, unable to interpret input")]
    [InlineData("""{"owner": 5}""", "Input should be a valid string")]
    [InlineData("""{"tags": [1]}""", "tags must be a list of strings")]
    [InlineData("""{"connector_config": "x"}""", "connector_config must be an object")]
    public async Task A_change_no_session_can_take_changes_nothing(string change, string detail)
    {
        await using var server = await StartAsync();
        using var http = server.Http(server.AdminToken);
        var before = await http.GetStringAsync("/api/sessions/demo");
        var (status, answer) = await SendAsync(
            http, HttpMethod.Patch, "/api/sessions/demo",
            change.Contains("display_name", StringComparison.Ordinal) ? change : change[..^1] + ", \"display_name\": \"changed\"}");
        Assert.Equal((HttpStatusCode.UnprocessableEntity, detail), (status, Text(answer, "detail")));
        Assert.Equal(before, await http.GetStringAsync("/api/sessions/demo"));
    }

    [Fact]
    public async Task Every_field_that_may_change_does_and_no_other()
    {
        await using var server = await StartAsync("ushell"); // it takes any setting
        using var http = server.Http(server.AdminToken);
        var (status, session) = await SendAsync(http, HttpMethod.Patch, "/api/sessions/demo", """
            {"display_name": "D", "visibility": "private", "auto_start": "off", "tags": ["x"], "recording_enabled": true, "owner": "bob",
             "input_mode": "hijack", "connector_config": {"k": "v"}, "session_id": "other", "connector_type": "ssh", "ephemeral": true}
            """);
        Assert.Equal(HttpStatusCode.OK, status);
        Assert.Equal(
            ("demo", "D", "ushell", "private", "bob", "hijack", false, true),
            (Text(session, "session_id"), Text(session, "display_name"), Text(session, "connector_type"), Text(session, "visibility"),
                Text(session, "owner"), Text(session, "input_mode"), session.GetProperty("auto_start").GetBoolean(),
                session.GetProperty("recording_enabled").GetBoolean()));
        Assert.Equal("x", Assert.Single(session.GetProperty("tags").EnumerateArray()).GetString());
        // The connector runs with what it was started with until it is started again.
        Assert.True(session.GetProperty("config_pending_restart").GetBoolean());
        Assert.Equal("hijack", server.Hub.Registry.Get("demo")!.InputMode);
        Assert.True(server.Deps.Registry.TryGetDefinition("demo", out var def));
        Assert.Equal((false, "v"), (def.Ephemeral, def.ConnectorConfig["k"]));

        var restarted = await C100Server.ReadJsonAsync(await http.PostAsync("/api/sessions/demo/restart", null));
        Assert.False(restarted.GetProperty("config_pending_restart").GetBoolean());

        // Nor does one that is stopped owe anything: the next is built from what is stored.
        (_, session) = await SendAsync(http, HttpMethod.Patch, "/api/sessions/demo", """{"connector_config": {"k": "w"}}""");
        Assert.True(session.GetProperty("config_pending_restart").GetBoolean());
        var stopped = await C100Server.ReadJsonAsync(await http.PostAsync("/api/sessions/demo/disconnect", null));
        Assert.False(stopped.GetProperty("config_pending_restart").GetBoolean());

        (_, session) = await SendAsync(http, HttpMethod.Patch, "/api/sessions/demo", """{"owner": null, "display_name": null, "recording_enabled": null}""");
        Assert.Equal((null, "demo", false), (Text(session, "owner"), Text(session, "display_name"), session.GetProperty("recording_enabled").GetBoolean()));
    }

    [Fact]
    public async Task Only_an_admin_gives_a_session_away()
    {
        await using var server = await StartAsync();
        using var admin = server.Http(server.AdminToken);
        using var oscar = server.Http(server.Token("oscar", "operator"));
        await SendAsync(oscar, HttpMethod.Post, "/api/sessions", """{"session_id": "mine"}""");
        var (status, answer) = await SendAsync(oscar, HttpMethod.Patch, "/api/sessions/mine", """{"owner": "oscar", "visibility": "private"}""");
        Assert.Equal((HttpStatusCode.Forbidden, "admin privileges required to reassign owner"), (status, Text(answer, "detail")));
        Assert.Equal("public", Text(await C100Server.ReadJsonAsync(await oscar.GetAsync("/api/sessions/mine")), "visibility"));
    }

    /// <summary>Connecting a session that was disconnected brings its shell back.</summary>
    [Fact]
    public async Task A_disconnected_session_can_be_connected_again()
    {
        await using var server = await StartAsync();
        using var http = server.Http(server.AdminToken);
        await http.PostAsync("/api/sessions/demo/disconnect", null);
        Assert.Null(server.Hub.Registry.Get("demo")?.WorkerWs);
        var again = await C100Server.ReadJsonAsync(await http.PostAsync("/api/sessions/demo/connect", null));
        Assert.True(again.GetProperty("connected").GetBoolean());
        var worker = server.Hub.Registry.Get("demo")?.WorkerWs;
        Assert.NotNull(worker);

        // One that runs goes on as it is.
        await http.PostAsync("/api/sessions/demo/connect", null);
        Assert.Same(worker, server.Hub.Registry.Get("demo")!.WorkerWs);
    }

    private static string? Text(JsonElement value, string field) => value.GetProperty(field).GetString();
}
