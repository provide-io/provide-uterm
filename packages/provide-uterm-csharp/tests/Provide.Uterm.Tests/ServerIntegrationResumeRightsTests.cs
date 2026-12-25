//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a resume token gives its bearer, over real sockets, against
/// testdata/resumerights_golden.json. Each step also says what reached the worker.
/// </summary>
public sealed class ServerIntegrationResumeRightsTests
{
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(10);

    [Fact]
    public async Task A_resume_token_gives_what_the_reference_gives_for_it()
    {
        foreach (var scenario in Rows("resumerights_golden.json", "scenarios", 24))
        {
            var name = Text(scenario, "name");
            await using var run = await Run.StartAsync(Text(scenario, "input_mode")!);
            var number = 0;
            foreach (var step in scenario.GetProperty("steps").EnumerateArray())
            {
                var answer = await run.StepAsync(step);
                var expected = step.TryGetProperty("answer", out var hello) ? hello.GetRawText().ReplaceLineEndings("").Replace(" ", "") : null;
                var actions = step.GetProperty("worker").EnumerateArray().Select(action => action.GetString()!).ToArray();
                number++;
                Assert.Equal((name, number, expected, string.Join(' ', actions)), (name, number, answer, await run.ActionsAsync(actions.Length)));
            }
        }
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
        private readonly C100Server _server;
        private readonly string _mode;
        private RecordingWorker _worker = new();
        private readonly ConcurrentQueue<string> _metrics;
        private string? _refusal;
        private int _seen;

        private Run(C100Server server, string mode, ConcurrentQueue<string> metrics)
        {
            _metrics = metrics;
            _server = server;
            _mode = mode;
            ConnectWorker();
        }

        internal static async Task<Run> StartAsync(string mode)
        {
            var metrics = new ConcurrentQueue<string>();
            var server = await C100Server.StartAsync(new C100Server.Options
            {
                Hub = hub => hub.OnMetric = (name, _) => metrics.Enqueue(name),
                Configure = cfg =>
                {
                    foreach (var id in new[] { "s1", "s2" })
                    {
                        cfg.Sessions.Add(new() { SessionId = id, DisplayName = id, ConnectorType = "shell", Visibility = "public", InputMode = mode });
                    }
                },
            });
            return new Run(server, mode, metrics);
        }

        internal int Counted(string metric) => _metrics.Count(name => name == metric);

        internal IEnumerable<string> HijackEvents =>
            from happened in _server.Hub.Router.GetRecentEvents("s1", 100)
            where ((string)happened["type"]!).StartsWith("hijack_", StringComparison.Ordinal)
            select $"{happened["type"]} {((Dictionary<string, object?>)happened["data"]!)["owner"]}";

        internal async Task ConnectAsync(string browser, string role, string worker = "s1")
        {
            _browsers[browser] = (await _server.BrowserAsync(_server.Token(browser, role), worker), worker);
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

        /// <summary>Do one step. What the new hello says, if the step is to resume.</summary>
        internal async Task<string?> StepAsync(JsonElement step)
        {
            var browser = step.TryGetProperty("browser", out var given) ? given.GetString()! : "";
            switch (Text(step, "do"))
            {
                case "connect":
                    await ConnectAsync(browser, Text(step, "role")!, step.TryGetProperty("session", out var session) ? session.GetString()! : "s1");
                    return null;
                case "leave":
                    _browsers.Remove(browser, out var left);
                    var state = _server.Hub.Registry.Get(left.Worker)!;
                    var others = state.Browsers.Count - 1;
                    await left.Socket.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
                    await UntilAsync(() => state.Browsers.Count <= others);
                    return null;
                case "recreate":
                    using (var http = _server.Http(_server.AdminToken))
                    {
                        Assert.Equal(200, (await SendAsync(http, "DELETE", "/api/sessions/s1")).Status);
                        var again = JsonSerializer.Serialize(new { session_id = "s1", connector_type = "shell", auto_start = false, input_mode = _mode, visibility = "public" });
                        Assert.Equal(200, (await SendAsync(http, "POST", "/api/sessions", again)).Status);
                    }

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

        public ValueTask DisposeAsync() => _server.DisposeAsync();
    }
}
