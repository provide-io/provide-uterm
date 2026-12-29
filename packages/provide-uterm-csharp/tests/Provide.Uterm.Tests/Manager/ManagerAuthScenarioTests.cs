//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Manager;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Manager;

public sealed class ManagerAuthScenarioTests
{
    [Fact]
    public async Task State_saves_are_private_and_preserve_neighboring_files()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "manager_state.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing manager state fixture");
        using var fixture = JsonDocument.Parse(await File.ReadAllTextAsync(
            Path.Combine(directory.FullName, "spec", "manager_state.json")));
        var row = fixture.RootElement;
        var root = Directory.CreateTempSubdirectory();
        try
        {
            var path = Path.Combine(root.FullName, row.GetProperty("name").GetString()!);
            var content = row.GetProperty("content").GetString()!;
            var neighbors = row.GetProperty("neighbors").EnumerateArray()
                .Select(item => Path.Combine(root.FullName, item.GetString()!)).ToArray();
            foreach (var name in neighbors) await File.WriteAllTextAsync(name, content);
            for (var i = 0; i < 2; i++)
            {
                var config = new ManagerConfig { Port = 0, StateFile = path, TimeseriesDir = root.FullName };
                await using var server = new ManagerServer(new AgentManager(config)) { Getenv = _ => null };
                await server.StartAsync();
            }
            Assert.True(File.Exists(path));
            if (!OperatingSystem.IsWindows())
                Assert.Equal(Convert.ToInt32(row.GetProperty("mode").GetString(), 8), (int)File.GetUnixFileMode(path));
            foreach (var name in neighbors) Assert.Equal(content, await File.ReadAllTextAsync(name));
        }
        finally { root.Delete(recursive: true); }
    }

    internal static WorkerProgram Worker(string mode) =>
        new(Path.Combine(AppContext.BaseDirectory, "worker", OperatingSystem.IsWindows() ? "ManagerWorker.exe" : "ManagerWorker"), mode);

    private const string FileName = "manager_golden.json";
    public static IEnumerable<object[]> Scenarios() => Rows(FileName, "scenarios", 20)
        .Select((row, index) => new object[] { index, Text(row, "name")! });

    [Theory]
    [MemberData(nameof(Scenarios))]
    public async Task Manager_matches_the_reference(int index, string name)
    {
        var template = Golden(FileName, "scenarios")[index].GetRawText();
        var links = Golden(FileName, "links").EnumerateObject()
            .Where(link => template.Contains("{configs}/" + link.Name, StringComparison.Ordinal)).ToArray();
        if (OperatingSystem.IsWindows() && links.Length > 0) return; // Creating symlinks can require privileges.
        var root = Directory.CreateTempSubdirectory();
        var configs = root.CreateSubdirectory("configs").FullName;
        var state = Path.Combine(root.FullName, "state.json");
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        var token = deadline.Token;
        var scenario = JsonNode.Parse(template.Replace("{configs}/",
            JsonEncodedText.Encode(configs + Path.DirectorySeparatorChar).ToString(), StringComparison.Ordinal))!;
        Assert.Equal(name, (string?)scenario["name"]);
        var host = Golden(FileName, "host").GetString()!;
        var config = new ManagerConfig
        {
            Port = 0, SpawnConfigDir = configs, StateFile = state, HealthCheckIntervalS = 0,
            LogDir = Path.Combine(root.FullName, "logs"), TimeseriesDir = Path.Combine(root.FullName, "samples"),
            MaxAgents = (int?)scenario["config"]!["max_agents"] ?? 200,
            CorsOrigins = scenario["config"]!["cors_origins"]?.Deserialize<List<string>>() ?? new ManagerConfig().CorsOrigins,
        };
        foreach (var entry in Golden(FileName, "workers").EnumerateObject())
            config.Workers[entry.Name] = Worker(entry.Value.ValueKind == JsonValueKind.Null ? "idle" : entry.Value.GetRawText());
        foreach (var item in Golden(FileName, "configs").EnumerateObject())
            File.WriteAllText(Path.Combine(configs, item.Name), item.Value.GetString());
        File.WriteAllText(Path.Combine(root.FullName, "outside.yaml"), "worker_type: idle\n");
        foreach (var link in links)
            File.CreateSymbolicLink(Path.Combine(configs, link.Name), link.Value.GetString()!);
        if (scenario["state"] is { } saved) File.WriteAllText(state, saved.ToJsonString());
        var pids = new HashSet<int>();
        ManagerServer NewServer() => new(new AgentManager(config)) { Getenv = key => (string?)scenario["env"]![key] };
        var server = NewServer();
        using var http = new HttpClient();
        try
        {
            await server.StartAsync(token);
            foreach (var step in scenario["steps"]!.AsArray().OfType<JsonObject>())
            {
                switch ((string?)step["do"])
                {
                    case "ask": await Ask(step); break;
                    case "socket": await Socket(step); break;
                    case "fleet":
                        var snapshot = JsonSerializer.SerializeToNode(await server.Manager.SnapshotAsync(token))!;
                        foreach (var field in step["fleet"]!.AsObject()) Same(field.Value, snapshot[field.Key]);
                        var agents = snapshot["agents"]!.AsArray();
                        Assert.Equal(step["agents"]!.AsObject().Count, agents.Count);
                        foreach (var agent in agents.OfType<JsonObject>())
                        {
                            var expected = step["agents"]![(string)agent["agent_id"]!]!;
                            foreach (var field in expected.AsObject()) Same(field.Value, agent[field.Key]);
                            if ((int?)agent["pid"] is > 0 and var pid) pids.Add(pid);
                        }
                        break;
                    case "rounds":
                        for (int i = 0; i < (int)step["count"]!; i++) await server.Manager.RoundAsync();
                        break;
                    case "until":
                        var watch = Stopwatch.StartNew();
                        do
                        {
                            if ((bool)step["watched"]!) await server.Manager.RoundAsync();
                            var got = server.Manager.Get((string)step["agent"]!);
                            if (got?.State == (string?)step["state"]) break;
                            Assert.True(watch.Elapsed < TimeSpan.FromSeconds(8), $"{step}: {got?.State} {got?.Fields["error_message"]}");
                            await Task.Delay(20, token);
                        } while (true);
                        break;
                    case "forget_queue": // Cancellation removes the pending entries immediately.
                        Assert.DoesNotContain(server.Manager.List(), a => a.State == "queued");
                        break;
                    case "wait": await Task.Delay(TimeSpan.FromSeconds((double)step["seconds"]!), token); break;
                    case "stop":
                        await server.StopAsync();
                        var savedState = JsonNode.Parse(File.ReadAllText(state))!;
                        var states = new JsonObject();
                        foreach (var (id, info) in savedState["agents"]!.AsObject()) states[id] = (string?)info!["state"];
                        savedState["states"] = states;
                        foreach (var field in step["saved"]!.AsObject()) Same(field.Value, savedState[field.Key]);
                        Assert.Equal((int)step["still_running"]!, pids.Count(Alive));
                        break;
                    case "start":
                        await server.DisposeAsync();
                        server = NewServer();
                        await server.StartAsync(token);
                        break;
                    default: Assert.Fail(step.ToString()); break;
                }
            }
        }
        finally
        {
            await server.DisposeAsync();
            root.Delete(true);
        }

        async Task Ask(JsonObject step)
        {
            var url = server.BaseAddress + (string?)step["path"];
            if (step["query"] is JsonObject query)
                url += "?" + string.Join("&", query.Select(kv => kv.Key + "=" + Uri.EscapeDataString((string)kv.Value!)));
            using var req = new HttpRequestMessage(new HttpMethod((string)step["method"]!), url);
            req.Headers.Host = host;
            if (step["headers"] is JsonObject headers)
                foreach (var (key, value) in headers)
                    if (key == "host") req.Headers.Host = (string)value!;
                    else req.Headers.Add(key, (string)value!);
            if (step["body"] is { } body) req.Content = new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json");
            using var reply = await http.SendAsync(req, token);
            var text = await reply.Content.ReadAsStringAsync(token);
            Assert.True((int)reply.StatusCode == (int)step["status"]!, $"{url} {reply.StatusCode} {text}");
            var answer = JsonNode.Parse(text)!;
            Mask(answer);
            Same(step["answer"], answer);
        }

        async Task Socket(JsonObject step)
        {
            using var client = new ClientWebSocket();
            client.Options.CollectHttpResponseDetails = true;
            client.Options.SetRequestHeader("Host", host);
            if (step["headers"] is JsonObject headers)
                foreach (var (key, value) in headers) client.Options.SetRequestHeader(key, (string)value!);
            var uri = new Uri("ws" + server.BaseAddress![4..] + (string?)step["path"]);
            if (step["status"] is { } status)
            {
                await Assert.ThrowsAsync<WebSocketException>(() => client.ConnectAsync(uri, token));
                Assert.Equal((int)status, (int)client.HttpStatusCode);
                return;
            }
            await client.ConnectAsync(uri, token);
            if (step["closed"] is { } code)
            {
                var result = await client.ReceiveAsync(new ArraySegment<byte>(new byte[4096]), token);
                Assert.Equal((int)code, (int?)result.CloseStatus);
            }
            else Assert.Equal(WebSocketState.Open, client.State);
        }

        void Mask(JsonNode? item)
        {
            if (item is JsonArray list) foreach (var value in list) Mask(value);
            if (item is not JsonObject obj) return;
            foreach (var (key, value) in obj.ToArray())
            {
                if (value == null) continue;
                if (key == "pid")
                {
                    pids.Add((int)value);
                    obj[key] = "<pid>";
                }
                else if (key is "last_update_time" or "started_at" or "stopped_at" or "completed_at" or "queued_at" or "updated_at" or "error_timestamp")
                    obj[key] = "<time>";
                else Mask(value);
            }
        }
    }

    private static void Same(JsonNode? expected, JsonNode? actual) =>
        Assert.True(JsonNode.DeepEquals(expected, actual), $"expected {expected}, got {actual}");

    private static bool Alive(int pid)
    {
        try { using var p = Process.GetProcessById(pid); return !p.HasExited; }
        catch (ArgumentException) { return false; }
    }
}
