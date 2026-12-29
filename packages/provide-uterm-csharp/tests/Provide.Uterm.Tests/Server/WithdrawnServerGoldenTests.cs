//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.IdentityModel.Tokens.Jwt;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using Provide.Uterm.Gui;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What a server does with whatever is open when a right is withdrawn: the sections
/// <c>leases</c> and <c>scenarios</c> of the corpus that <see cref="WithdrawnGoldenTests"/> replays.
/// </summary>
public sealed class WithdrawnServerGoldenTests
{
    private const string Corpus = WithdrawnGoldenTests.Corpus;
    private const string WorkerToken = "the-token-of-every-worker"; // pragma: allowlist secret

    private static Task<C100Server> StartAsync(string mode, string[] links, params IEnumerable<string> sessions) => C100Server.StartAsync(new()
    {
        Configure = config =>
        {
            config.Auth.WorkerBearerToken = WorkerToken;
            config.Auth.HeaderModeAcknowledged = true;
            config.Sessions =
            [
                .. Golden(Corpus, "wire").EnumerateArray().Where(one => sessions.Contains(Text(one, "session_id"))).Select(one => new SessionDefinition
                {
                    SessionId = Text(one, "session_id")!, Visibility = Text(one, "visibility")!, Owner = Text(one, "owner")!,
                    TenantId = Text(one, "tenant_id"), ConnectorType = "shell", AutoStart = false, InputMode = "hijack",
                }),
            ];
        },
        Deps = (config, hub) =>
        {
            config.Auth.Mode = mode;
            var tunnels = new MemoryTunnelStore();
            tunnels.PutToken("s1", new TokenRecord
            {
                TunnelType = "terminal", ExpiresAt = double.PositiveInfinity,
                ShareTokenHash = links.Contains("watch") ? TunnelTokens.HashToken("watch") : "",
                ControlTokenHash = links.Contains("drive") ? TunnelTokens.HashToken("drive") : "",
            });
            return C100Server.Default(config, hub, tunnels: tunnels);
        },
    });

    /// <summary>The worker of the session s1, which hears what it is told to do.</summary>
    private sealed class Worker(C100Server server) : IDisposable
    {
        private readonly ClientWebSocket _socket = new();
        private readonly ControlFrameDecoder _decoder = new();
        private int _marks;

        internal async Task ConnectAsync()
        {
            _socket.Options.SetRequestHeader("Authorization", "Bearer " + WorkerToken);
            await _socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/worker/s1/term"), CancellationToken.None);
            var hello = ControlChannelCodec.EncodeControlFrame(new()
            {
                ["type"] = "worker_hello", ["input_mode"] = "hijack", ["protocol_version"] = 1, ["capabilities"] = new Dictionary<string, object?>(),
            });
            await _socket.SendAsync(Encoding.UTF8.GetBytes(hello), WebSocketMessageType.Text, true, CancellationToken.None);
            await ToldAsync();
        }

        /// <summary>The actions it was told since the last time.</summary>
        internal async Task<List<string>> ToldAsync()
        {
            var mark = $"mark-{++_marks}";
            while (server.Hub.Registry.Get("s1")?.WorkerWs is null) await Task.Delay(5);
            await server.Hub.Conn.SendWorkerAsync("s1", new() { ["type"] = mark }, CancellationToken.None);
            var actions = new List<string>();
            while (true)
            {
                foreach (var chunk in _decoder.Feed((await C100Server.NextMessageAsync(_socket))!).OfType<ControlChunk>())
                {
                    if (chunk.Control["type"] as string == mark) return actions;
                    if (chunk.Control["type"] as string == "control") actions.Add((string)chunk.Control["action"]!);
                }
            }
        }

        public void Dispose() => _socket.Dispose();
    }

    // -- one lease, step after step ---------------------------------------------------------

    private static readonly Dictionary<string, string> Uses = new()
    {
        ["acquire"] = """{"lease_s": 600}""",
        ["heartbeat"] = """{"lease_s": 600}""",
        ["send"] = """{"keys": "x"}""",
        ["step"] = "{}",
        ["gui/click"] = """{"x": 1, "y": 1}""",
        ["gui/click with no such button"] = """{"button": "x"}""",
        ["gui/type"] = """{"text": "x"}""",
        ["gui/key"] = """{"key_name": "Enter"}""",
        ["gui/drag"] = """{"start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2}""",
    };

    private static string SignIn(AuthConfig auth, JsonElement by, long began)
    {
        var key = new SymmetricSecurityKey(Encoding.UTF8.GetBytes(auth.JwtPublicKeyPem!));
        var claims = new Dictionary<string, object>
        {
            ["sub"] = Text(by, "subject")!,
            [auth.JwtRolesClaim] = new[] { Text(by, "role")! },
            [auth.JWTTenantClaim] = Text(by, "tenant")!,
            [auth.JwtScopesClaim] = "*",
            ["iss"] = auth.JwtIssuer,
            ["aud"] = auth.JwtAudience,
            ["exp"] = began + by.GetProperty("ends_in_s").GetInt64(),
        };
        return new JwtSecurityTokenHandler().WriteToken(new JwtSecurityToken(
            new JwtHeader(new SigningCredentials(key, SecurityAlgorithms.HmacSha256)), JwtPayload.Deserialize(JsonSerializer.Serialize(claims))));
    }

    [Fact]
    public async Task A_lease_lasts_as_long_as_the_newest_sign_in_that_uses_it()
    {
        var wrong = new List<string>();
        foreach (var row in Rows(Corpus, "leases", 17))
        {
            await using var server = await StartAsync("jwt", ["drive"], "s1");
            server.Config.Auth.ClockSkewSeconds = 0;
            using var worker = new Worker(server);
            await worker.ConnectAsync();
            server.Hub.Registry.Get("s1")!.GraphicalSession = new MemoryGraphicalSession(9, 9);
            var (began, lease) = (DateTimeOffset.UtcNow.ToUnixTimeSeconds(), "");
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                var how = Text(step, "how")!;
                if (step.GetProperty("by") is { ValueKind: JsonValueKind.Object } by)
                {
                    using var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
                    http.DefaultRequestHeaders.Add("Authorization", "Bearer " + SignIn(server.Config.Auth, by, began));
                    if (Text(by, "link") is { } link) http.DefaultRequestHeaders.Add("cookie", "uterm_tunnel_s1=" + link);
                    var path = how == "acquire" ? how : $"{lease}/{how.Split(' ')[0]}";
                    var body = Uses.GetValueOrDefault(how);
                    var (status, said) = await SendAsync(http, body is null ? "GET" : "POST", "/worker/s1/hijack/" + path, body);
                    if (how == "acquire") lease = Text(said, "hijack_id")!;
                    if (status != step.GetProperty("status").GetInt32()) wrong.Add($"{Text(row, "name")}, {how}: {status}");
                }
                else
                {
                    server.Deps.TunnelStore!.DeleteToken("s1");
                    server.Server.OpenVisits.SessionChanged("s1");
                }

                var lasts = await LastsAsync(server, began);
                var recorded = step.GetProperty("lasts_s") is { ValueKind: JsonValueKind.Number } number ? number.GetDouble() : (double?)null;
                if (lasts != recorded) wrong.Add($"{Text(row, "name")}, {how}: lasts {lasts}");
            }
        }

        Assert.Empty(wrong);
    }

    /// <summary>Until when the lease is good by the sign-in that it is held with; null once it has ended.</summary>
    private static async Task<double?> LastsAsync(C100Server server, long began)
    {
        var visits = server.Server.OpenVisits;
        if (visits.Of("s1").SingleOrDefault(visit => visit.Door == Door.Lease) is not { } lease) return null;
        await visits.LookAsync(lease, new Patience(new RealClock()));
        return lease.End is null ? lease.Grounds.Principal!.SignedInUntil - began : null;
    }

    // -- one server, step after step --------------------------------------------------------

    private sealed class Scenario(C100Server server, Worker worker) : IAsyncDisposable
    {
        private readonly Dictionary<string, (Visit Visit, Func<Task<string>> Ended, IDisposable Holds)> _kept = [];
        private string _key = "", _keyId = "";

        internal async Task<string> StepAsync(JsonElement step)
        {
            var said = new SortedDictionary<string, string>(StringComparer.Ordinal);
            var path = Text(step, "path")!.Replace("{key_id}", _keyId, StringComparison.Ordinal);
            var link = step.TryGetProperty("link", out var kind) ? kind.GetString() : null;
            var before = server.Server.OpenVisits.All.ToHashSet();
            var answered = "";
            if (step.TryGetProperty("method", out var method))
            {
                using var http = Client(step.GetProperty("person"), link);
                var body = step.TryGetProperty("body", out var sent) ? sent.GetRawText()
                    : path.EndsWith("/acquire", StringComparison.Ordinal) ? """{"owner": "somebody"}""" : null;
                var (status, answer) = await SendAsync(http, method.GetString()!, path, body);
                if (path == "/api/keys") (_key, _keyId) = (Text(answer, "key")!, Text(answer, "key_id")!);
                if (Keep(step) is { } lease) _kept[lease] = (Assert.Single(New()), () => Task.FromResult("{}"), new MemoryStream());
                answered = $"status {status}, ";
            }
            else if (path.StartsWith("/ws/", StringComparison.Ordinal))
            {
                answered = $"role {await BrowserAsync(step, path, link, New)}, ";
            }
            else
            {
                var http = Client(step.GetProperty("person"), link);
                var asked = http.GetAsync(path, HttpCompletionOption.ResponseHeadersRead);
                if (path.EndsWith("/stream", StringComparison.Ordinal)) await asked;
                _kept[Keep(step)!] = (await ComesAsync(New), () => AnsweredAsync(asked), http);
            }

            // A watcher consumes its change signal before awaiting the decision.
            // Wait for the actual end of each visit due to close in this step.
            foreach (var expected in step.GetProperty("ended").EnumerateObject())
            {
                await _kept[expected.Name].Visit.Ended.WaitAsync(TimeSpan.FromSeconds(5));
            }
            await SettleAsync();
            foreach (var (name, (visit, ended, holds)) in _kept.ToList())
            {
                if (visit.End is null) continue;
                _kept.Remove(name);
                said[name] = await ended();
                while (server.Server.OpenVisits.All.Contains(visit)) await Task.Delay(5);
                holds.Dispose();
            }

            return $"{answered}ended {string.Join("; ", said)}, worker {string.Join(", ", await worker.ToldAsync())}";

            IEnumerable<Visit> New() => server.Server.OpenVisits.All.Where(visit => !before.Contains(visit));
        }

        internal static string Recorded(JsonElement step)
        {
            var answered = step.TryGetProperty("role", out var role) ? $"role {role.GetString()}, "
                : step.TryGetProperty("status", out var status) ? $"status {status}, "
                : "";
            var ended = step.GetProperty("ended").EnumerateObject().OrderBy(one => one.Name, StringComparer.Ordinal)
                .Select(one => $"[{one.Name}, {JsonSerializer.Serialize(one.Value)}]");
            return $"{answered}ended {string.Join("; ", ended)}, worker {string.Join(", ", step.GetProperty("worker").EnumerateArray())}";
        }

        private static string? Keep(JsonElement step) => step.TryGetProperty("keep", out var name) ? name.GetString() : null;

        private Dictionary<string, string> Headers(JsonElement person, string? link)
        {
            var headers = new Dictionary<string, string>();
            if (person.ValueKind == JsonValueKind.String)
            {
                headers["x-api-key"] = _key;
            }
            else
            {
                headers["x-uterm-principal"] = Text(person, "subject")!;
                headers["x-uterm-role"] = Text(person, "role")!;
                if (Text(person, "tenant") is { } tenant) headers["x-uterm-tenant"] = tenant;
            }

            if (link is not null) headers["cookie"] = "uterm_tunnel_s1=" + link;
            return headers;
        }

        private HttpClient Client(JsonElement person, string? link)
        {
            var http = new HttpClient(new HttpClientHandler { UseCookies = false }) { BaseAddress = new Uri(server.BaseUrl) };
            foreach (var (name, value) in Headers(person, link)) http.DefaultRequestHeaders.Add(name, value);
            return http;
        }

        private async Task<string> BrowserAsync(JsonElement step, string path, string? link, Func<IEnumerable<Visit>> comes)
        {
            var socket = new ClientWebSocket();
            foreach (var (name, value) in Headers(step.GetProperty("person"), link)) socket.Options.SetRequestHeader(name, value);
            await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}{path}"), CancellationToken.None);
            var decoder = new ControlFrameDecoder();
            var hello = decoder.Feed((await C100Server.NextMessageAsync(socket))!).OfType<ControlChunk>().First().Control;
            Assert.Equal("hello", hello["type"]);
            _kept[Keep(step)!] = (await ComesAsync(comes), ClosedAsync, socket);
            return (string)hello["role"]!;

            async Task<string> ClosedAsync()
            {
                while (await C100Server.NextMessageAsync(socket) is not null)
                {
                    // What was on its way before.
                }

                return $$"""{"code":{{(int)socket.CloseStatus!}},"reason":"{{socket.CloseStatusDescription}}"}""";
            }
        }

        /// <summary>The visit that somebody is, once it is known who it is.</summary>
        private async Task<Visit> ComesAsync(Func<IEnumerable<Visit>> comes)
        {
            while (true)
            {
                if (comes().SingleOrDefault() is { Grounds.Principal: not null } visit)
                {
                    await server.Server.OpenVisits.SettleAsync(visit);
                    return visit;
                }

                await Task.Delay(5);
            }
        }

        /// <summary>Until everything that changed was judged.</summary>
        private async Task SettleAsync()
        {
            foreach (var visit in server.Server.OpenVisits.All)
            {
                using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
                while (visit.Changed.IsCompleted && visit.End is null) await Task.Delay(5, limit.Token);
            }
        }

        private static async Task<string> AnsweredAsync(Task<HttpResponseMessage> asked)
        {
            using var answer = await asked;
            var body = await answer.Content.ReadAsStringAsync();
            var status = ((int)answer.StatusCode).ToString(CultureInfo.InvariantCulture);
            if (status != "200") return $$"""{"status":{{status}},"detail":{{JsonSerializer.Serialize(Detail(JsonDocument.Parse(body).RootElement))}}}""";
            return $$"""{"status":200,"event":{{body.TrimEnd().Split("\n\n")[^1]["data: ".Length..]}}}""";
        }

        public async ValueTask DisposeAsync()
        {
            foreach (var (visit, ended, holds) in _kept.Values)
            {
                // A request that still waits has to end some day.
                visit.Finish(End.Changed);
                await ended();
                holds.Dispose();
            }
        }
    }

    public static TheoryData<string> Scenarios => [.. Golden(Corpus, "scenarios").EnumerateArray().Select(one => Text(one, "name")!)];

    [Theory]
    [MemberData(nameof(Scenarios))]
    public async Task Whatever_is_open_ends_with_the_right_to_it(string name)
    {
        var steps = Rows(Corpus, "scenarios", 6).Single(one => Text(one, "name") == name).GetProperty("steps").EnumerateArray().ToList();
        await using var server = await StartAsync("header", ["watch", "drive"], "s1", "s2", "open", "carols");
        using var worker = new Worker(server);
        await worker.ConnectAsync();
        await using var scenario = new Scenario(server, worker);
        foreach (var step in steps)
        {
            Assert.Equal($"{Text(step, "what")}: {Scenario.Recorded(step)}", $"{Text(step, "what")}: {await scenario.StepAsync(step)}");
        }
    }
}
