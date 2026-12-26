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

public sealed class ManagerAuthToolTests
{
    [Fact]
    public async Task Tools_match_every_request_and_refuse_a_redirect()
    {
        await using var wire = new Coverage100.TinyHttpServer(_ => 302);
        using var tools = new ManagerTools(new Uri(wire.Url("/")), "operator");
        Assert.Equal(15, ManagerTools.Names.Count);
        foreach (var row in Rows("manager_golden.json", "tools", 23))
        {
            using var request = tools.Request(Text(row, "tool")!, JsonNode.Parse(row.GetProperty("args").GetRawText())!.AsObject());
            Assert.Equal(Text(row, "method"), request.Method.Method);
            Assert.Equal(Text(row, "target"), request.RequestUri!.PathAndQuery);
            Assert.Equal(Text(row, "authorization"), request.Headers.Authorization!.ToString());
            var actual = request.Content == null ? null : JsonNode.Parse(await request.Content.ReadAsStringAsync());
            Assert.True(JsonNode.DeepEquals(JsonNode.Parse(row.GetProperty("body").GetRawText()), actual));
        }
        var answer = await tools.CallAsync("swarm_status", new());
        Assert.Equal("redirect refused: HTTP 302", (string?)answer["error"]);
    }

    [Fact]
    public async Task Operator_tools_can_pause_and_resume_the_fleet()
    {
        var cfg = new ManagerConfig { Port = 0, AuthToken = "operator" };
        await using var server = new ManagerServer(new AgentManager(cfg));
        await server.StartAsync();
        using var tools = new ManagerTools(new Uri(server.BaseAddress!), cfg.AuthToken);
        Assert.True((bool)(await tools.CallAsync("swarm_pause", new()))["paused"]!);
        Assert.True((bool)(await tools.CallAsync("swarm_status", new()))["swarm_paused"]!);
        Assert.False((bool)(await tools.CallAsync("swarm_resume", new()))["paused"]!);
        using var stranger = new ManagerTools(new Uri(server.BaseAddress!));
        Assert.Equal("Unauthorized", (string?)(await stranger.CallAsync("agent_list", new()))["error"]);
    }
}
