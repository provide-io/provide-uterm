//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests;

public sealed class SessionPatchTests
{
    private const string Path = "/api/sessions/demo";

    [Fact]
    public async Task Patch_updates_the_definition_runtime_and_hub_and_tracks_restart_debt()
    {
        // ushell accepts arbitrary connector settings across a restart.
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Sessions[^1].ConnectorType = "ushell" });
        using var http = server.Http(server.AdminToken);
        Assert.True(server.Deps.Registry.TryGetDefinition("demo", out var def));
        def.ConnectorConfig["old"] = "removed";
        using var response = await http.PatchAsync(Path, C100Server.Json(new
        {
            owner = "alice", input_mode = "hijack", display_name = "Updated", visibility = "private",
            connector_config = new { keyboard_socket = "new", nested = new { enabled = true } },
            auto_start = "off", recording_enabled = true, tags = new[] { "one" }, connector_type = "ssh",
        }));
        var status = await C100Server.ReadJsonAsync(response.EnsureSuccessStatusCode());
        Assert.Equal("alice", status.GetProperty("owner").GetString());
        Assert.Equal("hijack", status.GetProperty("input_mode").GetString());
        Assert.True(server.Deps.Registry.TryGetStatus("demo", out var runtime));
        Assert.Equal("hijack", runtime.InputMode);
        Assert.Equal("hijack", server.Hub.Registry.Get("demo")!.InputMode);
        Assert.Equal(("alice", "hijack", "Updated", "private", "ushell"), (def.Owner, def.InputMode, def.DisplayName, def.Visibility, def.ConnectorType));
        Assert.False(status.GetProperty("auto_start").GetBoolean());
        Assert.True(status.GetProperty("recording_enabled").GetBoolean());
        Assert.Equal("one", Assert.Single(def.Tags));
        Assert.False(status.TryGetProperty("connector_config", out _));
        Assert.DoesNotContain("old", def.ConnectorConfig.Keys);
        Assert.Equal("new", def.ConnectorConfig["keyboard_socket"]);
        Assert.IsType<Dictionary<string, object?>>(def.ConnectorConfig["nested"]);
        Assert.True(status.GetProperty("config_pending_restart").GetBoolean());
        var metadata = await C100Server.ReadJsonAsync(await http.PatchAsync(Path, C100Server.Json(new { owner = (string?)null })));
        Assert.Null(metadata.GetProperty("owner").GetString());
        Assert.True(metadata.GetProperty("config_pending_restart").GetBoolean());
        var restart = await C100Server.ReadJsonAsync(await http.PostAsync(Path + "/restart", null));
        Assert.True(restart.GetProperty("connected").GetBoolean());
        Assert.False(restart.GetProperty("config_pending_restart").GetBoolean());
        await http.PostAsync(Path + "/disconnect", null);
        var stopped = await C100Server.ReadJsonAsync(await http.PatchAsync(Path, C100Server.Json(new { connector_config = new { } })));
        Assert.False(stopped.GetProperty("config_pending_restart").GetBoolean());
        Assert.Empty(def.ConnectorConfig);
    }

    [Fact]
    public async Task Even_the_current_operator_owner_needs_admin_to_reassign_or_clear_owner()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Sessions[^1].Owner = "alice" });
        using var http = server.Http(server.Token("alice", "operator"));
        foreach (var owner in new string?[] { "bob", null })
        {
            using var response = await http.PatchAsync(Path, C100Server.Json(new { owner, input_mode = "bad" }));
            Assert.Equal(HttpStatusCode.Forbidden, response.StatusCode);
            Assert.Equal("admin privileges required to reassign owner", (await C100Server.ReadJsonAsync(response)).GetProperty("detail").GetString());
        }
    }

    [Theory]
    [InlineData("{")]
    [InlineData("[]")]
    [InlineData("null")]
    public async Task Invalid_patch_bodies_leave_the_session_untouched(string payload)
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var before = await http.GetStringAsync(Path);
        using var response = await http.PatchAsync(Path, new StringContent(payload, Encoding.UTF8, "application/json"));
        Assert.Equal(HttpStatusCode.UnprocessableEntity, response.StatusCode);
        Assert.Equal("request body must be a JSON object", (await C100Server.ReadJsonAsync(response)).GetProperty("detail").GetString());
        Assert.Equal(before, await http.GetStringAsync(Path));
    }

    [Fact]
    public async Task Immutable_fields_alone_return_the_existing_status_without_a_restart()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var before = await http.GetStringAsync(Path);
        using var response = await http.PatchAsync(Path, C100Server.Json(new { session_id = "other", connector_type = "ssh" }));
        Assert.Equal(HttpStatusCode.OK, response.StatusCode);
        Assert.Equal(before, await response.Content.ReadAsStringAsync());
        Assert.Equal(before, await http.GetStringAsync(Path));
    }

    [Fact]
    public async Task Opening_input_releases_the_active_lease_and_applies_numeric_flags()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        using var exclusive = await http.PatchAsync(Path, C100Server.Json(new { input_mode = "hijack" }));
        exclusive.EnsureSuccessStatusCode();
        using var lease = await http.PostAsync("/worker/demo/hijack/acquire", C100Server.Json(new { owner = "tester", lease_s = 30 }));
        lease.EnsureSuccessStatusCode();
        var worker = server.Hub.Registry.Get("demo")!;
        Assert.NotNull(worker.HijackSession);

        using var response = await http.PatchAsync(Path, C100Server.Json(new { input_mode = "open", auto_start = 0, recording_enabled = 1 }));
        var status = await C100Server.ReadJsonAsync(response.EnsureSuccessStatusCode());
        Assert.False(status.GetProperty("auto_start").GetBoolean());
        Assert.True(status.GetProperty("recording_enabled").GetBoolean());
        Assert.Equal("open", worker.InputMode);
        Assert.Null(worker.HijackSession);
    }

    [Fact]
    public async Task Allowed_connector_target_is_stored_after_egress_validation()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c =>
        {
            c.Sessions[^1].AutoStart = false;
            c.Sessions[^1].ConnectorType = "telnet";
            c.Security.BlockPrivateConnectorTargets = false;
        } });
        using var http = server.Http(server.AdminToken);
        using var response = await http.PatchAsync(Path, C100Server.Json(new { connector_config = new { host = "127.0.0.1" } }));
        Assert.Equal(HttpStatusCode.OK, response.StatusCode);
        Assert.True(server.Deps.Registry.TryGetDefinition("demo", out var def));
        Assert.Equal("127.0.0.1", def.ConnectorConfig["host"]);
    }

    [Theory]
    [InlineData("""{"connector_config":{"host":"a","host":"b"}}""", "connector_config contains duplicate keys")]
    [InlineData("""{"connector_config": [], "tags": 2}""", "connector_config must be an object")]
    [InlineData("""{"input_mode": 1, "tags": [false]}""", "tags must be a list of strings")]
    [InlineData("""{"input_mode":"bad","tags":[1]}""", "tags must be a list of strings")]
    [InlineData("""{"input_mode":null}""", "input_mode must be 'open' or 'hijack'")]
    [InlineData("""{"tags":2}""", "tags must be a list of strings")]
    [InlineData("""{"visibility":1,"tags":[false]}""", "tags must be a list of strings")]
    [InlineData("""{"visibility":true}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"visibility":false}""", "visibility must be 'public', 'operator', or 'private'")]
    [InlineData("""{"visibility":"secret","input_mode":"bad"}""", "Value error, invalid input_mode for demo: bad")]
    [InlineData("""{"owner":5,"visibility":"secret"}""", "Input should be a valid string")]
    [InlineData("""{"input_mode":"hijack","visibility":"hidden"}""", "Value error, invalid visibility for demo: 'hidden'")]
    [InlineData("""{"auto_start":"maybe"}""", "Input should be a valid boolean, unable to interpret input")]
    public async Task Validation_precedes_all_changes(string fields, string expected)
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var before = await http.GetStringAsync(Path);
        using var response = await http.PatchAsync(Path, new StringContent(fields[..^1] + """, "display_name":"changed"}""", Encoding.UTF8, "application/json"));
        Assert.Equal(HttpStatusCode.UnprocessableEntity, response.StatusCode);
        Assert.Equal(expected, (await C100Server.ReadJsonAsync(response)).GetProperty("detail").GetString());
        Assert.Equal(before, await http.GetStringAsync(Path));
    }

    [Fact]
    public async Task Invalid_live_capture_configuration_refuses_the_whole_patch()
    {
        if (OperatingSystem.IsWindows()) return;
        var folder = Directory.CreateTempSubdirectory("cap-");
        try
        {
            var socket = System.IO.Path.Combine(folder.FullName, "c.sock");
            await using var server = await C100Server.StartAsync(new() { Configure = c =>
            {
                var session = c.Sessions[^1];
                session.ConnectorType = "pty_capture";
                session.ConnectorConfig = new() { ["socket_path"] = socket };
            } });
            using var http = server.Http(server.AdminToken);
            Assert.True(server.Deps.Registry.TryGetStatus("demo", out var status));
            Assert.True(status.Connected, status.LastError);
            var before = await http.GetStringAsync(Path);
            using var response = await http.PatchAsync(Path, C100Server.Json(new
            {
                owner = "alice", input_mode = "hijack", connector_config = new { socket_path = socket, cols = "wide" },
            }));
            Assert.Equal(HttpStatusCode.UnprocessableEntity, response.StatusCode);
            Assert.Equal("invalid literal for int() with base 10: 'wide'",
                (await C100Server.ReadJsonAsync(response)).GetProperty("detail").GetString());
            Assert.Equal(before, await http.GetStringAsync(Path));
            Assert.True(server.Deps.Registry.TryGetDefinition("demo", out var def));
            Assert.Equal(socket, Assert.Single(def.ConnectorConfig).Value);
        }
        finally { folder.Delete(recursive: true); }
    }

    [Theory]
    [InlineData("ssh", "host", "169.254.169.254")]
    [InlineData("telnet", "host", "127.0.0.1")]
    [InlineData("websocket", "url", "ws://127.0.0.1/socket")]
    [InlineData("websocket", "url", "https://example.org")]
    [InlineData("websocket", "url", "ws://")]
    [InlineData("ssh", "client_key_path", "forbidden")]
    public async Task Blocked_target_rejects_the_whole_patch(string type, string key, string value)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c =>
        {
            c.Sessions[^1].AutoStart = false;
            c.Sessions[^1].ConnectorType = type;
            c.Security.BlockPrivateConnectorTargets = true;
        } });
        using var http = server.Http(server.AdminToken);
        using var response = await http.PatchAsync(Path, C100Server.Json(new
        {
            owner = "new", input_mode = "hijack", connector_type = "shell",
            connector_config = new Dictionary<string, string> { [key] = value },
        }));
        Assert.Equal(HttpStatusCode.UnprocessableEntity, response.StatusCode);
        Assert.True(server.Deps.Registry.TryGetDefinition("demo", out var def));
        Assert.Equal(("admin", "open"), (def.Owner, def.InputMode));
        Assert.Empty(def.ConnectorConfig);
    }
}
