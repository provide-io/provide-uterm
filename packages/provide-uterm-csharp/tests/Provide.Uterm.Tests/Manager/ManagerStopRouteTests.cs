//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using Provide.Uterm.Manager;

namespace Provide.Uterm.Tests.Manager;

public class ManagerStopRouteTests
{
    [Fact]
    public async Task Stop_Path_Without_An_Id_Is_404_Not_A_Throw()
    {
        // "/swarm/agents/stop" matches both the "/swarm/agents/" prefix and the
        // "/stop" suffix with no id between them. It used to enter the stop route,
        // throw from the id slice ([14..13]) and echo the exception in a 500.
        var mgr = new AgentManager(new ManagerConfig { Host = "127.0.0.1", Port = FreePort() });
        await using var server = new ManagerServer(mgr);
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };

        var noId = await http.PostAsync("/swarm/agents/stop", new StringContent(""));
        Assert.Equal(HttpStatusCode.NotFound, noId.StatusCode);
        Assert.Equal("{\"detail\":\"not found\"}", await noId.Content.ReadAsStringAsync());

        // An unknown id still takes the stop route and answers its own 404.
        var unknown = await http.PostAsync("/swarm/agents/x/stop", new StringContent(""));
        Assert.Equal(HttpStatusCode.NotFound, unknown.StatusCode);
        Assert.Equal("{\"ok\":false}", await unknown.Content.ReadAsStringAsync());
    }

    /// <summary>A body that nests past 64 levels is what malformed JSON is here: none.</summary>
    [Theory]
    [InlineData(64, "bot")]
    [InlineData(65, "default")]
    [InlineData(5000, "default")]
    [InlineData(200000, "default")]
    public async Task A_body_is_read_as_deep_as_it_may_nest(int levels, string worker)
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Host = "127.0.0.1", Port = FreePort() }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        var body = Server.JsonNestingTests.Object(levels, fields: """ "worker_type":"bot", """);
        using var answer = await http.PostAsync("/swarm/agents", new StringContent(body));
        Assert.Equal(HttpStatusCode.OK, answer.StatusCode);
        Assert.Contains($"\"{worker}\"", await answer.Content.ReadAsStringAsync(), StringComparison.Ordinal);
    }
}
