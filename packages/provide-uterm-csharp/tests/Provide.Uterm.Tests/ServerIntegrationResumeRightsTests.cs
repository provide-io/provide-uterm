//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a resume token gives its bearer, over real sockets, against
/// testdata/resumerights_golden.json. Each step also says what reached the worker.
/// </summary>
public sealed class ServerIntegrationResumeRightsTests
{
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(10);

    [Theory]
    [InlineData("scenarios", 36)]
    [InlineData("restarts", 4)]
    public async Task A_resume_token_gives_what_the_reference_gives_for_it(string section, int count)
    {
        foreach (var scenario in Rows("resumerights_golden.json", section, count))
        {
            var name = Text(scenario, "name");
            await using var run = await Run.StartAsync(Text(scenario, "input_mode")!, isKept: section == "restarts");
            var number = 0;
            foreach (var step in scenario.GetProperty("steps").EnumerateArray())
            {
                var answer = await run.StepAsync(step);
                var expected = step.TryGetProperty("answer", out var hello) ? hello.GetRawText().ReplaceLineEndings("").Replace(" ", "") : null;
                var actions = (step.TryGetProperty("worker", out var told) ? told.EnumerateArray() : default).Select(action => action.GetString()!).ToArray();
                number++;
                Assert.Equal((name, number, expected, string.Join(' ', actions)), (name, number, answer, await run.ActionsAsync(actions.Length)));
            }
        }
    }

    [Fact]
    public void A_token_is_good_for_whom_it_was_given_to()
    {
        foreach (var row in Rows("resumerights_golden.json", "holders", 14))
        {
            Assert.Equal((row.GetRawText(), row.GetProperty("same").GetBoolean()), (row.GetRawText(), Holder("had") == Holder("shows")));

            string Holder(string which)
            {
                var principal = new Principal { SubjectId = Given("subject") ?? "anonymous", TenantId = Given("tenant") };
                if (Given("issuer") is { } issuer) principal.Claims["iss"] = issuer;
                var link = Given("link");
                return ResumeTokenStore.HolderOf(link is null ? principal : principal.With(new Principal { SubjectId = "share:s1:operator" }), link ?? "");

                string? Given(string name) => row.GetProperty(which).TryGetProperty(name, out var value) ? value.GetString() : null;
            }
        }
    }

    /// <summary>A control plane that fails keeps nobody from getting the terminal back.</summary>
    [Fact]
    public async Task A_hijack_that_cannot_be_written_down_ends_all_the_same()
    {
        await using var run = await Run.StartAsync("hijack", isKept: true);
        await run.ConnectAsync("a", "admin");
        Assert.Null(await run.RefusalAsync("a"));
        Assert.Equal("pause", await run.ActionsAsync(1));
        await run.BreakAsync();
        await run.LeaveAsync("a");
        Assert.Equal("resume", await run.ActionsAsync(1));
        Assert.Contains(run.Logged, said => said.StartsWith("error resume_token_not_kept error=", StringComparison.Ordinal));
    }

    /// <summary>What a browser hears that may not have the hijack, and what is kept of one that has it.</summary>
    [Fact]
    public async Task A_hijack_is_given_to_one_browser_and_not_in_open_mode()
    {
        await using var open = await Run.StartAsync("open");
        await open.ConnectAsync("a", "admin");
        Assert.Equal("Hijack not available in open input mode.", await open.RefusalAsync("a"));

        await using var run = await Run.StartAsync("hijack");
        foreach (var admin in new[] { "a", "b" }) await run.ConnectAsync(admin, "admin");
        await run.ConnectAsync("c", "operator");
        Assert.Equal("Hijack requires admin role.", await run.RefusalAsync("c"));
        Assert.Null(await run.RefusalAsync("a"));
        Assert.Equal("Already hijacked by another client.", await run.RefusalAsync("b"));
        await run.ReleaseAsync("b");
        await run.ReleaseAsync("a");
        Assert.Equal(["hijack_acquired dashboard_ws", "hijack_released dashboard_ws"], run.HijackEvents);
        Assert.Equal((1, 1, 1), (run.Counted("hijack_acquires_total"), run.Counted("hijack_conflicts_total"), run.Counted("hijack_releases_total")));
    }

    private sealed class Run : IAsyncDisposable
    {
        private readonly Dictionary<string, (ClientWebSocket Socket, string Worker)> _browsers = [];
        private readonly Dictionary<string, string> _tokens = [];
        private readonly string _database = Path.Combine(Path.GetTempPath(), $"resume-{Guid.NewGuid():N}.db");
        private readonly SqliteEngine? _kept;
        private readonly string _mode;
        private C100Server _server = null!;
        private int _links;
        private RecordingWorker _worker = new();
        private readonly ConcurrentQueue<string> _metrics = new();
        private string? _refusal;
        private int _seen;

        private Run(string mode, bool isKept)
        {
            _mode = mode;
            _kept = isKept ? new SqliteEngine(_database) : null;
        }

        /// <param name="mode">The input mode of the sessions.</param>
        /// <param name="isKept">Whether the control plane is on disk, and outlives the server.</param>
        internal static async Task<Run> StartAsync(string mode, bool isKept = false)
        {
            var run = new Run(mode, isKept);
            await run.StartServerAsync();
            return run;
        }

        private async Task StartServerAsync()
        {
            if (_kept is not null)
            {
                await _kept.OpenAsync();
                await _kept.MigrateAsync();
            }

            _server = await C100Server.StartAsync(new C100Server.Options
            {
                Hub = hub =>
                {
                    hub.OnMetric = (name, _) => _metrics.Enqueue(name);
                    hub.OnLog = (level, message) => Logged.Enqueue($"{level} {message}");
                },
                Deps = (cfg, hub) => C100Server.Default(cfg, hub, tunnels: new MemoryTunnelStore(), controlPlane: _kept),
                Configure = cfg =>
                {
                    foreach (var id in new[] { "s1", "s2" })
                    {
                        cfg.Sessions.Add(new() { SessionId = id, DisplayName = id, ConnectorType = "shell", Visibility = "public", InputMode = _mode });
                    }
                },
            });
            Rotate();
            ConnectWorker();
        }

        private async Task StopServerAsync()
        {
            await _server.DisposeAsync();
            if (_kept is not null) await _kept.CloseAsync();
        }

        /// <summary>The links of s1 are others from now on.</summary>
        private void Rotate()
        {
            _links++;
            _server.Deps.TunnelStore!.PutToken("s1", new TokenRecord
            {
                ShareTokenHash = TunnelTokens.HashToken($"share-{_links}"),
                ControlTokenHash = TunnelTokens.HashToken($"control-{_links}"),
                ExpiresAt = double.MaxValue,
            });
        }

        internal ConcurrentQueue<string> Logged { get; } = new();

        /// <summary>From now on the control plane does nothing but fail.</summary>
        internal Task BreakAsync() => _kept!.CloseAsync();

        internal int Counted(string metric) => _metrics.Count(name => name == metric);

        internal IEnumerable<string> HijackEvents =>
            from happened in _server.Hub.Router.GetRecentEvents("s1", 100)
            where ((string)happened["type"]!).StartsWith("hijack_", StringComparison.Ordinal)
            select $"{happened["type"]} {((Dictionary<string, object?>)happened["data"]!)["owner"]}";

        internal Task ConnectAsync(string browser, string role) => ConnectAsync(browser, _server.Token(browser, role), "s1", null);

        private async Task ConnectAsync(string browser, string? token, string worker, string? link)
        {
            var cookie = link is null ? null : $"uterm_tunnel_{worker}={link}-{_links}";
            _browsers[browser] = (await _server.BrowserAsync(token, worker, cookie: cookie), worker);
            Assert.NotEqual("null", await HelloAsync(browser));
        }

        /// <summary>Ask for the hijack: what the browser is told against it, or null.</summary>
        internal async Task<string?> RefusalAsync(string browser)
        {
            _refusal = null;
            await SayAsync(browser, new { type = "hijack_request" });
            await HelloAsync(browser);
            return _refusal;
        }

        internal async Task ReleaseAsync(string browser)
        {
            await SayAsync(browser, new { type = "hijack_release" });
            await HelloAsync(browser);
        }

        private void ConnectWorker()
        {
            _worker = new RecordingWorker();
            _seen = 0;
            Assert.True(_server.Hub.Conn.RegisterWorker("s1", _worker));
            _server.Hub.Conn.SetWorkerHello("s1", _mode);
        }

        /// <summary>What reached the worker since it was last asked: at least <paramref name="count"/> actions, if they come.</summary>
        internal async Task<string> ActionsAsync(int count)
        {
            await UntilAsync(() => _worker.Actions.Count >= _seen + count);
            var actions = _worker.Actions.Skip(_seen).ToList();
            _seen += actions.Count;
            return string.Join(' ', actions);
        }

        private static async Task UntilAsync(Func<bool> done)
        {
            for (var end = DateTime.UtcNow + Patience; !done() && DateTime.UtcNow < end;)
            {
                await Task.Delay(5);
            }
        }

        internal async Task LeaveAsync(string browser)
        {
            _browsers.Remove(browser, out var left);
            var state = _server.Hub.Registry.Get(left.Worker)!;
            var others = state.Browsers.Count - 1;
            await left.Socket.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
            await UntilAsync(() => state.Browsers.Count <= others);
        }

        /// <summary>Do one step. What the new hello says, if the step is to resume.</summary>
        internal async Task<string?> StepAsync(JsonElement step)
        {
            var browser = step.TryGetProperty("browser", out var given) ? given.GetString()! : "";
            switch (Text(step, "do"))
            {
                case "connect":
                    var signIn = Given("person") is { } person ? _server.TokenFor(person, Given("tenant"), Text(step, "role")!) : null;
                    await ConnectAsync(browser, signIn, Given("session") ?? "s1", Given("link"));
                    return null;
                case "restart":
                    await StopServerAsync();
                    _browsers.Clear();
                    await StartServerAsync();
                    return null;
                case "rotate":
                    Rotate();
                    return null;
                case "leave":
                    await LeaveAsync(browser);
                    return null;
                case "recreate":
                    using (var http = _server.Http(_server.AdminToken))
                    {
                        Assert.Equal(200, (await SendAsync(http, "DELETE", "/api/sessions/s1")).Status);
                        var again = JsonSerializer.Serialize(new { session_id = "s1", connector_type = "shell", auto_start = false, input_mode = _mode, visibility = "public" });
                        Assert.Equal(200, (await SendAsync(http, "POST", "/api/sessions", again)).Status);
                    }

                    Rotate();
                    ConnectWorker();
                    return null;
                case "resume":
                    object? token = step.TryGetProperty("token", out var literal) ? literal : _tokens[Text(step, "token_of")!];
                    await SayAsync(browser, new { type = "resume", token });
                    return await HelloAsync(browser);
                case "hijack":
                    await RefusalAsync(browser);
                    return null;
                default:
                    await ReleaseAsync(browser);
                    return null;
            }

            string? Given(string name) => step.TryGetProperty(name, out var value) ? value.GetString() : null;
        }

        private Task SayAsync(string browser, object frame) => _browsers[browser].Socket.SendAsync(
            Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(
                JsonSerializer.Deserialize<Dictionary<string, object?>>(JsonSerializer.Serialize(frame))!)),
            WebSocketMessageType.Text,
            true,
            CancellationToken.None);

        /// <summary>The hello among what the browser got, up to the answer to a ping; "null" for none.</summary>
        private async Task<string> HelloAsync(string browser)
        {
            await SayAsync(browser, new { type = "ping" });
            var hello = "null";
            while (true)
            {
                var message = await C100Server.NextMessageAsync(_browsers[browser].Socket) ?? throw new InvalidOperationException("closed");
                foreach (var chunk in new ControlFrameDecoder().Feed(message).OfType<ControlChunk>())
                {
                    var frame = JsonSerializer.SerializeToElement(chunk.Control);
                    if (Text(frame, "type") == "pong") return hello;
                    if (Text(frame, "type") == "error") _refusal = Text(frame, "message");
                    if (Text(frame, "type") != "hello") continue;
                    _tokens[browser] = Text(frame, "resume_token")!;
                    hello = JsonSerializer.Serialize(new[] { "can_hijack", "hijacked", "hijacked_by_me", "role" }
                        .ToDictionary(field => field, field => frame.GetProperty(field)));
                }
            }
        }

        public async ValueTask DisposeAsync()
        {
            await StopServerAsync();
            if (_kept is not null) SqliteTestDb.Delete(_database);
        }
    }
}
