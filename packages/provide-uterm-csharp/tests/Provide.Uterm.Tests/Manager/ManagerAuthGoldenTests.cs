//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Manager;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Manager;

/// <summary>
/// Whom the manager answers, against testdata/manager_auth_golden.json, a copy of the
/// TypeScript corpus that gen_manager_auth_golden.py records from Python. The rows of
/// workers' own tokens, of paths without a token and of sockets are left out: this
/// manager has no such routes.
/// </summary>
public sealed class ManagerAuthGoldenTests
{
    private const string File = "manager_auth_golden.json";

    private static string? Header(JsonElement scope, string name) => scope.GetProperty("headers").EnumerateArray()
        .Where(header => header[0].GetString() == name).Select(header => header[1].GetString()).FirstOrDefault();

    private static List<JsonElement> OverHttp(string section, int count, int kept)
    {
        var rows = Rows(File, section, count).Where(row => Text(row.GetProperty("scope"), "type") == "http").ToList();
        Assert.Equal(kept, rows.Count);
        return rows;
    }

    [Fact]
    public void A_token_is_read_from_where_the_reference_reads_it()
    {
        foreach (var row in OverHttp("extracted", 17, 10))
        {
            if (row.GetProperty("pass_through").GetBoolean()) continue; // The preflight, which is asked below.
            var scope = row.GetProperty("scope");
            Assert.Equal(
                (Text(row, "name"), Text(row, "token")),
                (Text(row, "name"), ManagerAuth.Presented(Header(scope, "authorization"), Header(scope, "x-api-token"))));
        }
    }

    [Fact]
    public void Without_a_token_for_workers_only_the_operator_is_known()
    {
        var token = Golden(File, "operator_token").GetString()!;
        var presented = new Dictionary<string, string>
        {
            ["the operator token"] = token,
            ["the fleet token"] = Golden(File, "fleet_token").GetString()!,
            ["a derived token"] = Text(Golden(File, "derived")[0], "token")!,
            ["nothing"] = "",
        };
        foreach (var row in Rows(File, "no_fleet_token", 4))
        {
            Assert.Equal(row.GetProperty("authorized").GetBoolean(), ManagerAuth.IsOperator(presented[Text(row, "token")!], token));
        }
    }

    private static async Task<ManagerServer> StartAsync()
    {
        var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = FreePort(), AuthToken = Golden(File, "operator_token").GetString() }));
        await server.StartAsync();
        return server;
    }

    /// <summary>
    /// Without credentials nothing is answered, be it a route of this manager or not. It
    /// has no sockets, so those rows are left out.
    /// </summary>
    [Fact]
    public async Task A_stranger_is_refused_on_every_route()
    {
        await using var server = await StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        var routes = Rows("routeaccess_golden.json", "manager", 38).Where(row => Text(row, "method") != "WS")
            .Select(row => (Method: Text(row, "method")!, Path: Text(row, "path")!, Status: row.GetProperty("status").GetInt32())).ToList();
        Assert.Equal(36, routes.Count);
        // Its own, for which the reference has other names.
        routes.AddRange([("GET", "/swarm/agents", 401), ("POST", "/swarm/agents", 401), ("POST", "/swarm/agents/a/stop", 401), ("DELETE", "/swarm/agents/a", 401)]);
        foreach (var (method, path, status) in routes)
        {
            using var request = new HttpRequestMessage(new HttpMethod(method), path.Replace("{agent_id}", "a", StringComparison.Ordinal));
            using var answer = await http.SendAsync(request);
            Assert.Equal((method, path, status), (method, path, (int)answer.StatusCode));
        }
    }

    [Fact]
    public async Task A_request_is_answered_or_refused_as_by_the_reference()
    {
        await using var server = await StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        foreach (var row in OverHttp("requests", 12, 9))
        {
            var scope = row.GetProperty("scope");
            var name = Text(row, "name")!;
            if (name is "a worker reporting its own status" or "a public path" or "something under a public prefix") continue;
            using var request = new HttpRequestMessage(new HttpMethod(Text(scope, "method")!), Text(scope, "path"));
            if (Header(scope, "authorization") is { } bearer) request.Headers.Add("Authorization", bearer);
            using var answer = await http.SendAsync(request);
            var reached = row.GetProperty("reached_inner").GetBoolean();
            Assert.Equal((name, reached), (name, (int)answer.StatusCode != 401));
            if (!reached) Assert.Equal(Text(row.GetProperty("sent")[1], "body"), await answer.Content.ReadAsStringAsync());
        }
    }

    /// <summary>Whatever somebody puts into a header, it is a wrong token and not a fault of the server.</summary>
    [Fact]
    public async Task A_token_outside_ASCII_is_refused()
    {
        await using var server = await StartAsync();
        using var handler = new SocketsHttpHandler { RequestHeaderEncodingSelector = (_, _) => System.Text.Encoding.UTF8 };
        using var http = new HttpClient(handler) { BaseAddress = new Uri(server.BaseAddress!) };
        foreach (var (header, value) in new[] { ("Authorization", "Bearer op\u00e9rator"), ("X-Api-Token", "\u7aef\u672b") })
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, "/swarm/agents");
            Assert.True(request.Headers.TryAddWithoutValidation(header, value));
            using var answer = await http.SendAsync(request);
            Assert.Equal(401, (int)answer.StatusCode);
        }
    }
}

public sealed class ManagerAuthSocketTests
{
    [Fact]
    public async Task Both_sockets_close_without_an_operator_token()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0, AuthToken = "operator" }));
        await server.StartAsync();
        using var stop = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        foreach (var path in new[] { "/ws/swarm", "/ws/mcp-client" })
        {
            using var client = new System.Net.WebSockets.ClientWebSocket();
            await client.ConnectAsync(new UriBuilder(server.BaseAddress!) { Scheme = "ws", Path = path }.Uri, stop.Token);
            var close = await client.ReceiveAsync(new ArraySegment<byte>(new byte[1024]), stop.Token);
            Assert.Equal(4403, (int?)close.CloseStatus);
        }
    }

    [Fact]
    public async Task A_worker_may_only_report_for_itself()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = 0, AuthToken = "operator" }))
        {
            Getenv = name => name == "UTERM_MANAGER_WORKER_TOKEN" ? Golden("manager_auth_golden.json", "secret").GetString() : null,
        };
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        http.DefaultRequestHeaders.Authorization = new("Bearer", Text(Golden("manager_auth_golden.json", "derived")[0], "token"));
        using var own = await http.PostAsync("/agent/agent-1/register", new StringContent("{}"));
        Assert.NotEqual(401, (int)own.StatusCode);
        using var other = await http.PostAsync("/agent/agent-2/register", new StringContent("{}"));
        Assert.Equal(401, (int)other.StatusCode);
        using var control = await http.PostAsync("/agent/agent-1/pause", null);
        Assert.Equal(401, (int)control.StatusCode);
    }
}

public sealed class ManagerAuthWorkerGoldenTests
{
    [Fact]
    public void Worker_scope_and_credentials_match_the_reference()
    {
        const string file = "manager_auth_golden.json";
        foreach (var row in Rows(file, "derived", 9))
            Assert.Equal(Text(row, "token"), ManagerAuth.Derive(Text(row, "secret")!, Text(row, "agent_id")!));
        foreach (var row in Rows(file, "routes", 18))
            Assert.Equal(Text(row, "agent_id"), ManagerAuth.ReportingAgent(Text(row, "method"), Text(row, "path")!));

        var token = Golden(file, "operator_token").GetString()!;
        var fleet = Golden(file, "fleet_token").GetString()!;
        var secret = Golden(file, "secret").GetString()!;
        var tokens = new Dictionary<string, string>
        {
            ["the operator token"] = token,
            ["the fleet token"] = fleet,
            ["this agent's own derived token"] = ManagerAuth.Derive(secret, "agent-1"),
            ["another agent's derived token"] = ManagerAuth.Derive(secret, "agent-2"),
            ["a token derived under the wrong secret"] = ManagerAuth.Derive("other-secret", "agent-1"),
            ["no token at all"] = "",
            ["a token that is nearly the operator's"] = token + " ",
            ["the operator token in capitals"] = token.ToUpperInvariant(),
            ["a token that is not ASCII"] = "résumé",
        };
        foreach (var row in Rows(file, "authorized", 180))
        {
            var allowed = ManagerAuth.Allows(tokens[Text(row, "token")!], token, Text(row, "method"), Text(row, "path")!,
                fleet, row.GetProperty("has_secret").GetBoolean() ? secret : null, row.GetProperty("enforce_per_agent").GetBoolean());
            Assert.Equal(row.GetProperty("authorized").GetBoolean(), allowed);
        }
    }
}
