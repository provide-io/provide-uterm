//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Audit;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Gui;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A body that cannot be read is no empty one: every route that takes a body answers what
/// is none as the reference does, instead of going by its defaults.
/// </summary>
public sealed class RequestBodyTests
{
    private const string Corpus = "requestbodies_golden.json";

    /// <summary>What the server has no room for: no login through PAM, and on Windows none that has ended.</summary>
    private static bool IsHere(string path) =>
        path != "/api/pam-events" && !(OperatingSystem.IsWindows() && path.StartsWith("/api/previous-sessions", StringComparison.Ordinal));

    public static TheoryData<string, string> Routes()
    {
        var routes = new TheoryData<string, string>();
        foreach (var route in Rows(Corpus, "routes", 31).Where(one => IsHere(Text(one, "path")!)))
        {
            routes.Add(Text(route, "method")!, Text(route, "path")!);
        }

        Assert.Equal(OperatingSystem.IsWindows() ? 29 : 30, routes.Count);
        return routes;
    }

    /// <summary>A server with a session that has a worker and a console, and what it wrote into its audit log.</summary>
    private sealed class World(C100Server server, ConcurrentQueue<IReadOnlyDictionary<string, object?>> audited, DirectoryInfo folder) : IAsyncDisposable
    {
        internal C100Server Server => server;

        internal ConcurrentQueue<IReadOnlyDictionary<string, object?>> Audited => audited;

        internal HttpClient Http { get; } = new()
        {
            BaseAddress = new Uri(server.BaseUrl),
            DefaultRequestHeaders = { { "x-uterm-principal", "alice" }, { "x-uterm-role", "admin" }, { "x-uterm-tenant", "acme" } },
        };

        internal static async Task<World> StartAsync()
        {
            var audited = new ConcurrentQueue<IReadOnlyDictionary<string, object?>>();
            var folder = Directory.CreateTempSubdirectory("uterm-bodies-");
            var ended = Path.Combine(folder.FullName, "ended");
            if (!OperatingSystem.IsWindows())
            {
                var store = new CaptureStateStore(ended, 7, 100);
                store.Track(new() { SessionId = "pam-bob-capture-4-10", ConnectorType = "pty_capture", TenantId = "acme" }, "i");
                store.KeepScreen("pam-bob-capture-4-10", "$", 80, 24, []);
                await store.EndAsync("pam-bob-capture-4-10");
            }

            var server = await C100Server.StartAsync(new()
            {
                Configure = config =>
                {
                    config.Sessions = [new SessionDefinition { SessionId = "s1", ConnectorType = "shell", AutoStart = false, TenantId = "acme" }];
                    config.SessionPersistence = new() { PreviousKeepDays = OperatingSystem.IsWindows() ? 0 : 7, StateDir = ended };
                },
                Deps = (config, hub) =>
                {
                    config.Auth.Mode = "header";
                    config.Auth.HeaderModeAcknowledged = true;
                    config.Auth.ApiKeysEnabled = true;
                    return C100Server.Default(config, hub, tunnels: new MemoryTunnelStore(), audit: new AuditTrail { OnAction = audited.Enqueue });
                },
            });
            Assert.True(server.Hub.Conn.RegisterWorker("s1", new RecordingWorker()));
            server.Hub.Registry.Get("s1")!.GraphicalSession = new MemoryGraphicalSession(6, 4);
            return new World(server, audited, folder);
        }

        /// <summary>The path with the id of what has been made for each name in it.</summary>
        internal async Task<string> PathAsync(string path)
        {
            foreach (var (what, at, key) in new[]
            {
                ("{profile}", "/api/profiles", "profile_id"), ("{group}", "/api/fanout/groups", "group_id"),
                ("{target}", "/api/graphical-targets", "target_id"), ("{lease}", "/worker/s1/hijack/acquire", "hijack_id"),
            })
            {
                if (!path.Contains(what, StringComparison.Ordinal)) continue;
                var good = key == "hijack_id" ? "{}"
                    : Rows(Corpus, "routes", 31).Single(one => Text(one, "path") == at).GetProperty("good").GetRawText();
                var (status, made) = await SendAsync(Http, "POST", at, good);
                Assert.True(status is 200 or 201, made.GetRawText());
                path = path.Replace(what, made.GetProperty(key).GetString(), StringComparison.Ordinal);
            }

            return path;
        }

        public async ValueTask DisposeAsync()
        {
            Http.Dispose();
            await server.DisposeAsync();
            folder.Delete(recursive: true);
        }
    }

    private static string? Told(JsonElement answer) =>
        answer.ValueKind != JsonValueKind.Object ? null
        : answer.TryGetProperty("detail", out var detail) || answer.TryGetProperty("error", out detail)
            ? detail.ValueKind == JsonValueKind.String ? detail.GetString() : null
        : null;

    private static async Task<HttpResponseMessage> AskAsync(JsonElement route, JsonElement sent)
    {
        await using var world = await World.StartAsync();
        using var request = new HttpRequestMessage(new HttpMethod(Text(route, "method")!), await world.PathAsync(Text(route, "path")!));
        var body = Text(sent, "body");
        request.Content = new ByteArrayContent(
            body is null ? [] : body == "@good" ? Encoding.UTF8.GetBytes(route.GetProperty("good").GetRawText()) : Convert.FromHexString(body));
        if (Text(sent, "type") is { } type) request.Content.Headers.ContentType = MediaTypeHeaderValue.Parse(type);
        return await world.Http.SendAsync(request);
    }

    [Theory]
    [MemberData(nameof(Routes))]
    public async Task What_is_no_object_is_answered_as_the_reference_does(string method, string path)
    {
        var route = Rows(Corpus, "routes", 31).Single(one => Text(one, "path") == path && Text(one, "method") == method);
        var bodies = Rows(Corpus, "bodies", 19);
        var wrong = new List<string>();
        for (var i = 0; i < bodies.Count; i++)
        {
            using var answer = await AskAsync(route, bodies[i]);
            var expected = route.GetProperty("statuses")[i].GetInt32();
            var said = await answer.Content.ReadAsStringAsync();
            var detail = route.GetProperty("details")[i].GetString();
            var told = detail is null ? null : Told(JsonElement.Parse(said));
            if ((int)answer.StatusCode != expected || told != detail)
            {
                wrong.Add($"{Text(bodies[i], "name")}: {(int)answer.StatusCode} {told}, not {expected} {detail}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>What a request has to say is asked for, and nothing is made or written down without it.</summary>
    [Fact]
    public async Task What_a_request_lacks_is_said_and_changes_nothing()
    {
        foreach (var row in Rows(Corpus, "needed", 11))
        {
            await using var world = await World.StartAsync();
            var path = await world.PathAsync(Text(row, "path")!);
            world.Audited.Clear();
            var groups = (await SendAsync(world.Http, "GET", "/api/fanout/groups")).Body.GetArrayLength();
            var (status, answer) = await SendAsync(world.Http, Text(row, "method")!, path, row.GetProperty("body").GetRawText());
            var expected = row.GetProperty("status").GetInt32();
            Assert.Equal((row.ToString(), expected, Text(row, "detail")), (row.ToString(), status, expected == 200 ? null : Told(answer)));
            Assert.Equal((row.ToString(), expected == 200 ? 1 : 0), (row.ToString(), world.Audited.Count));
            Assert.Equal(groups, (await SendAsync(world.Http, "GET", "/api/fanout/groups")).Body.GetArrayLength());
        }
    }

    /// <summary>What is out of its range is refused, and characters are counted as people do, not .NET.</summary>
    [Fact]
    public async Task A_value_out_of_its_range_is_refused_and_not_brought_into_it()
    {
        var wrong = new List<string>();
        foreach (var row in Rows(Corpus, "limits", 92))
        {
            await using var world = await World.StartAsync();
            var body = JsonNode.Parse(row.GetProperty("others").GetRawText())!;
            var value = row.TryGetProperty("value", out var given)
                ? JsonNode.Parse(given.GetRawText())
                : string.Concat(Enumerable.Repeat(Text(row, "of"), row.GetProperty("count").GetInt32()));
            body[Text(row, "field")!] = value;
            var (status, answer) = await SendAsync(
                world.Http, Text(row, "method")!, await world.PathAsync(Text(row, "path")!), body.ToJsonString());
            var expected = row.GetProperty("status").GetInt32();
            // One type fewer: this port does not host captured logins yet.
            var detail = Text(row, "detail")?.Replace("'pty_capture', ", "", StringComparison.Ordinal);
            if (status != expected || (detail is not null && detail != Told(answer))) wrong.Add($"{row}: {status} {Told(answer)}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }
}
