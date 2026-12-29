//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Json;
using System.Net.WebSockets;
using System.Text.Json.Nodes;
using Provide.Uterm.Manager;

namespace Provide.Uterm.Tests.Manager;

public sealed class ManagerAuthEdgeTests
{
    [Fact]
    public async Task Settings_and_entrypoint_reject_invalid_inputs()
    {
        foreach (var config in new ManagerConfig[]
        {
            new() { MaxAgents = -1 }, new() { HealthCheckIntervalS = double.NaN },
            new() { WorkerRlimitNofileSoft = 10, WorkerRlimitNofileHard = 5 }, new() { WorkerEnvPrefix = "1" },
        }) Assert.Throws<InvalidOperationException>(config.Validate);
        Assert.Throws<ArgumentException>(() => new ManagerTools(new Uri("https://invalid.example/path")));
        Assert.Equal(0, ManagerHost.Run(["--version"]));
        Assert.Equal(2, await ManagerProgram.RunAsync(["--token", "example", "--unknown"], _ => null, TextWriter.Null));
    }

    [Fact]
    public async Task Status_events_filters_and_identities()
    {
        var config = new ManagerConfig { Port = 0 };
        var manager = new AgentManager(config);
        await using var server = new ManagerServer(manager);
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        async Task Check(string path, int expected, string? json = null)
        {
            using var response = json == null ? await http.GetAsync(path) : await http.PostAsync(path,
                new StringContent(json, System.Text.Encoding.UTF8, "application/json"));
            Assert.Equal((path, expected), (path, (int)response.StatusCode));
        }
        await Check("/agent/a/status", 422, "{");
        await Check("/agent/a/status", 422, """{"recent_actions":[false]}""");
        await Check("/agent/a/status", 200, """{"state":"running"}""");
        var events = await http.GetFromJsonAsync<JsonObject>("/agent/a/events");
        Assert.Equal("status_update", (string?)events!["events"]![0]!["type"]);
        await Check("/agent/a/status", 200, """{"error_timestamp":2,"recent_actions":[{"time":1,"action":"hello"},{}]}""");
        var updated = await http.GetFromJsonAsync<JsonObject>("/agent/a/events");
        Assert.Equal("error", (string?)updated!["events"]![0]!["type"]);
        Assert.Equal("hello", (string?)updated["events"]![1]!["action"]);
        Assert.Equal("UNKNOWN", (string?)updated["events"]![2]!["action"]);
        await Check("/agent/a/set-directive", 422, """{"turns":1.2}""");
        await Check("/agent/a/unknown", 404);
        await Check("/agent/a/session-data", 503);
        config.LoadIdentity = id => id == "a" ? new { session = "ok" } : null;
        await Check("/agent/a/session-data", 200);
        await Check("/agent/b/session-data", 404);
        config.LoadIdentity = _ => throw new FormatException();
        await Check("/agent/a/session-data", 422);
        config.LoadIdentity = _ => throw new IOException();
        await Check("/agent/a/session-data", 500);
        await Check("/agents?interactive_only=unknown", 422);
        var all = await http.GetFromJsonAsync<JsonObject>("/agents?state=running");
        Assert.Equal(1, (int?)all!["total"]);
        var interactive = await http.GetFromJsonAsync<JsonObject>("/agents?interactive_only=true");
        Assert.Equal(0, (int?)interactive!["total"]);
        await Check("/swarm/bust-respawn", 422, """{"enabled":1}""");
        await Check("/swarm/bust-respawn", 200, """{"enabled":false}""");
        await Check("/swarm/spawn", 422, "{}");
        await Check("/swarm/spawn-batch", 422, """{"config_paths":["one.yaml"],"group_size":0}""");
        await Check("/swarm/not-a-route", 404);
        await Check("/swarm/prune", 200, "{}");
        await Check("/swarm/timeseries/summary", 200);
        await Check("/swarm/timeseries/summary?window_minutes=no", 422);
        await Check("/swarm/agents", 200);
        Assert.Equal(1, manager.GetSwarmStatus()["agents"]);
        Assert.Equal("memory", manager.GetTimeseriesInfo()["plugin"]);
        using var deleted = await http.DeleteAsync("/swarm/agents/a");
        deleted.EnsureSuccessStatusCode();
    }

    [Fact]
    public async Task Browser_preflight_and_missing_socket()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var request = new HttpRequestMessage(HttpMethod.Options, "/agents");
        request.Headers.Add("Origin", http.BaseAddress.GetLeftPart(UriPartial.Authority));
        request.Headers.Add("Access-Control-Request-Method", "GET");
        request.Headers.Add("Access-Control-Request-Headers", "Authorization");
        using var result = await http.SendAsync(request);
        Assert.Equal("OK", await result.Content.ReadAsStringAsync());
        Assert.Contains("Authorization", result.Headers.GetValues("Access-Control-Allow-Headers"));
        using var socket = new ClientWebSocket();
        socket.Options.CollectHttpResponseDetails = true;
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        var uri = new UriBuilder(http.BaseAddress) { Scheme = "ws", Path = "/ws/unknown" }.Uri;
        await Assert.ThrowsAsync<WebSocketException>(() => socket.ConnectAsync(uri, deadline.Token));
        Assert.Equal(HttpStatusCode.NotFound, socket.HttpStatusCode);
    }

    [Fact]
    public async Task Monitor_marks_silent_agents_saves_and_shuts_down_when_idle()
    {
        var root = Directory.CreateTempSubdirectory();
        try
        {
            // Force the first save to fail after the heartbeat timeout, then
            // restore the path and prove that the monitor can still save.
            var blocked = Path.Combine(root.FullName, "state");
            await File.WriteAllTextAsync(blocked, "");
            var path = Path.Combine(blocked, "state.json");
            var manager = new AgentManager(new ManagerConfig
            {
                StateFile = path, AutoShutdownEnabled = true, AutoShutdownGraceS = 0,
                HeartbeatTimeoutS = 0, HealthCheckIntervalS = 0.01, SaveIntervalS = 0.01,
            });
            var idle = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            manager.Idle += () =>
            {
                manager.RequestShutdown();
                idle.TrySetResult();
            };
            // Keep one client until the periodic save has recovered. A pending
            // timer tick can run immediately after the failed save.
            manager.Clients = 1;
            manager.HadClient = true;
            manager.Spawn(agentId: "quiet");
            manager.Begin(_ => null, null);
            try
            {
                using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
                while (true)
                {
                    var snapshot = await manager.SnapshotAsync(timeout.Token);
                    if ((int?)System.Text.Json.JsonSerializer.SerializeToNode(snapshot)!["errors"] == 1) break;
                    await Task.Delay(10, timeout.Token);
                }
                Assert.False(idle.Task.IsCompleted);
                Assert.False(File.Exists(path));
                File.Delete(blocked);
                while (!File.Exists(path)) await Task.Delay(10, timeout.Token);
                Assert.False(idle.Task.IsCompleted);
                Interlocked.Decrement(ref manager.Clients);
                await idle.Task.WaitAsync(timeout.Token);
                Assert.Equal("error", manager.Get("quiet")!.State);
                Assert.Contains("HeartbeatTimeout", await File.ReadAllTextAsync(path), StringComparison.Ordinal);
            }
            finally
            {
                // Close also saves. Preserve an earlier assertion or timeout.
                if (File.Exists(blocked)) File.Delete(blocked);
                await manager.CloseAsync();
            }
            if (!OperatingSystem.IsWindows())
            {
                var link = Path.Combine(root.FullName, "linked.json");
                File.CreateSymbolicLink(link, path);
                var linked = new AgentManager(new ManagerConfig { StateFile = link });
                Assert.Throws<InvalidOperationException>(() => linked.Begin(_ => null, null));
            }
        }
        finally { root.Delete(true); }
    }
}
