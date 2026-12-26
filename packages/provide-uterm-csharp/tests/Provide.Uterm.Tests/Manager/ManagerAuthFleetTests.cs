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
