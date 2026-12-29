//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Json;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Manager;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Manager;

public sealed class ManagerAuthFleetTests
{
    [Fact]
    public async Task Registration_and_acknowledgement_are_separate_from_operator_actions()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var forged = await http.PostAsJsonAsync("/agent/a/register", new { paused = true });
        Assert.Equal(422, (int)forged.StatusCode);
        using var registered = await http.PostAsJsonAsync("/agent/a/register", new { state = "running" });
        registered.EnsureSuccessStatusCode();
        using var paused = await http.PostAsync("/agent/a/pause", null);
        paused.EnsureSuccessStatusCode();
        using var report = await http.PostAsJsonAsync("/agent/a/status", new { reported_at = 2 });
        Assert.Equal("pause", (await report.Content.ReadFromJsonAsync<JsonNode>())!["manager_command"]!["type"]!.GetValue<string>());
        using var stale = await http.PostAsJsonAsync("/agent/a/status", new { reported_at = 1, state = "error" });
        Assert.Equal("stale_report", (await stale.Content.ReadFromJsonAsync<JsonNode>())!["ignored"]!.GetValue<string>());
        using var ack = await http.PostAsJsonAsync("/agent/a/status", new { last_manager_command_seq = 1 });
        Assert.Null((await ack.Content.ReadFromJsonAsync<JsonNode>())!["manager_command"]);
    }

    [Fact]
    public async Task A_configuration_cannot_start_a_worker_without_a_sandbox()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 })) { Getenv = _ => null };
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var spawn = await http.PostAsync("/swarm/spawn?config_path=worker.yaml", null);
        Assert.Equal(400, (int)spawn.StatusCode);
        Assert.Contains("config dir is not configured", await spawn.Content.ReadAsStringAsync(), StringComparison.Ordinal);
        using var batch = await http.PostAsJsonAsync("/swarm/spawn-batch", new { config_paths = new[] { "a.yaml" } });
        Assert.Equal(400, (int)batch.StatusCode);
    }

    [Fact]
    public async Task The_fleet_has_a_bound_and_its_size_is_maintained_only_until_killed()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0 }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var rejected = await http.PostAsJsonAsync("/swarm/desired", new { count = 201 });
        Assert.Equal(400, (int)rejected.StatusCode);
        using var desired = await http.PostAsJsonAsync("/swarm/desired", new { count = 2 });
        desired.EnsureSuccessStatusCode();
        using var ended = await http.PostAsync("/swarm/kill-all", null);
        ended.EnsureSuccessStatusCode();
        var status = await http.GetFromJsonAsync<JsonNode>("/swarm/status");
        Assert.Equal(0, status!["desired_agents"]!.GetValue<int>());
    }
}

public sealed class ManagerAuthMoreTests
{
    [Fact]
    public void Explicit_numbers_are_never_reallocated()
    {
        foreach (var row in Rows("managerprocess_golden.json", "parsed", 17))
            Assert.Equal(row.GetProperty("index").Deserialize<long?>(), AgentManager.Index(Text(row, "id")!));
        foreach (var row in Rows("managerprocess_golden.json", "allocations", 9))
        {
            var agents = row.GetProperty("agents").EnumerateArray().Concat(row.GetProperty("processes").EnumerateArray())
                .Select(item => item.GetString()!).Distinct().ToArray();
            var current = new AgentManager();
            foreach (var id in agents) current.Spawn(agentId: id);
            Assert.Equal(row.GetProperty("allocated")[0].GetString(), current.Allocate());
        }
    }

    [Fact]
    public async Task Scope_and_config_are_validated_before_launch()
    {
        foreach (var row in Rows("managerprocess_golden.json", "scoped", 6))
        {
            var env = row.GetProperty("env").Deserialize<Dictionary<string, string?>>()!;
            WorkerProcess.Scope(env, Text(row, "agent_id")!, new ManagerConfig(), Text(row, "worker_token"));
            Assert.True(JsonNode.DeepEquals(JsonNode.Parse(row.GetProperty("scoped").GetRawText()), JsonSerializer.SerializeToNode(env)));
        }
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var cfg = new ManagerConfig { Port = 0, SpawnConfigDir = root.FullName, LogDir = Path.Combine(root.FullName, "logs") };
            cfg.Workers["idle"] = new WorkerProgram("/bin/sh", "-c", "exit 0");
            await using var server = new ManagerServer(new AgentManager(cfg));
            await server.StartAsync();
            using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
            var path = Path.Combine(root.FullName, "worker.yaml");
            foreach (var yaml in new[] { "worker_type: !!str idle", "key: &alias text\nother: *alias", "key: 1\nkey: 2", "key: a\n---\nkey: b", new string('x', 1048577) })
            {
                File.WriteAllText(path, yaml);
                using var failed = await http.PostAsync("/swarm/spawn?config_path=" + Uri.EscapeDataString(path), null);
                Assert.Equal(400, (int)failed.StatusCode);
            }
        }
        finally { root.Delete(true); }
    }
}

public sealed class ManagerAuthRuntimeTests
{
    [Fact]
    public async Task Full_capacity_is_a_refusal_for_every_entrypoint()
    {
        var config = new ManagerConfig { Port = 0, MaxAgents = 1 };
        await using var server = new ManagerServer(new AgentManager(config));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var admitted = await http.PostAsJsonAsync("/agent/a/register", new { state = "running" });
        admitted.EnsureSuccessStatusCode();
        using var refused = await http.PostAsJsonAsync("/swarm/agents", new { worker_type = "idle" });
        Assert.Equal(429, (int)refused.StatusCode);
    }

    [Fact]
    public async Task A_status_change_arrives_on_a_socket_and_a_sample_is_saved()
    {
        var root = Directory.CreateTempSubdirectory();
        try
        {
            using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            var token = deadline.Token;
            var config = new ManagerConfig { Port = 0, TimeseriesDir = root.FullName, TimeseriesIntervalS = 0.1 };
            await using var server = new ManagerServer(new AgentManager(config));
            await server.StartAsync(token);
            using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
            using var ws = new System.Net.WebSockets.ClientWebSocket();
            await ws.ConnectAsync(new UriBuilder(server.BaseAddress!) { Scheme = "ws", Path = "/ws/swarm" }.Uri, token);
            using var admitted = await http.PostAsJsonAsync("/agent/a/register", new { state = "running" }, token);
            admitted.EnsureSuccessStatusCode();
            var bytes = new byte[8192];
            var read = await ws.ReceiveAsync(bytes.AsMemory(), token);
            Assert.Equal(1, JsonNode.Parse(bytes.AsSpan(0, read.Count))!["running"]!.GetValue<int>());
            JsonNode? result;
            do
            {
                await Task.Delay(50, token);
                result = await http.GetFromJsonAsync<JsonNode>("/swarm/timeseries/recent", token);
            } while (result!["rows"]!.AsArray().Count == 0);
            Assert.True(File.Exists((string?)result["info"]!["path"]));
            await ws.CloseOutputAsync(System.Net.WebSockets.WebSocketCloseStatus.NormalClosure, "", token);
            var closed = await ws.ReceiveAsync(bytes.AsMemory(), token);
            Assert.Equal(System.Net.WebSockets.WebSocketMessageType.Close, closed.MessageType);
        }
        finally { root.Delete(true); }
    }
}

public sealed class ManagerAuthMonitorTests
{
    [Fact]
    public async Task Toggle_bust_replacement_and_wait_for_resume_before_stopping_a_bust_agent()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0, HealthCheckIntervalS = 0 }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var registered = await http.PostAsJsonAsync("/agent/a/register", new { state = "running", activity_context = "bUsT" });
        registered.EnsureSuccessStatusCode();
        await server.Manager.RoundAsync();
        Assert.Equal("running", server.Manager.Get("a")!.State);
        using var enabled = await http.PostAsJsonAsync("/swarm/bust-respawn", new { });
        enabled.EnsureSuccessStatusCode();
        using var pause = await http.PostAsync("/swarm/pause", null);
        pause.EnsureSuccessStatusCode();
        await server.Manager.RoundAsync();
        Assert.Equal("running", server.Manager.Get("a")!.State);
        using var resume = await http.PostAsync("/swarm/resume", null);
        resume.EnsureSuccessStatusCode();
        await server.Manager.RoundAsync();
        var status = await http.GetFromJsonAsync<JsonNode>("/agent/a/status");
        Assert.Equal("stopped", (string?)status!["state"]);
        Assert.Equal("bust_respawn", (string?)status["exit_reason"]);
    }
}
