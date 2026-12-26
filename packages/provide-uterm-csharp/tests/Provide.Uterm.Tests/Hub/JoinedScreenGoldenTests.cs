//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// The screen of whoever joins a session, against testdata/joinedscreen_golden.json, whose
/// generator says what a step is and what came of it.
/// </summary>
public sealed class JoinedScreenGoldenTests
{
    private const string Corpus = "joinedscreen_golden.json";
    private const string Id = "w1";

    /// <summary>What the worker sends last in a step, so that it is known what each browser was sent.</summary>
    private const string Mark = "\u0007mark";

    private sealed class Peer(ClientWebSocket socket) : IDisposable
    {
        private readonly ControlFrameDecoder _decoder = new();
        private readonly Queue<Dictionary<string, object?>> _heard = [];

        internal Task PrintAsync(string text) => socket.SendAsync(Encoding.UTF8.GetBytes(text), WebSocketMessageType.Text, true, default);

        internal Task SayAsync(Dictionary<string, object?> frame) => PrintAsync(ControlChannelCodec.EncodeControlFrame(frame));

        internal async Task<Dictionary<string, object?>> HearAsync()
        {
            while (_heard.Count == 0)
            {
                foreach (var chunk in _decoder.Feed(await C100Server.NextMessageAsync(socket) ?? throw new IOException("closed")))
                {
                    _heard.Enqueue(chunk is DataChunk data ? new() { ["type"] = "term", ["data"] = data.Data } : ((ControlChunk)chunk).Control);
                }
            }

            return _heard.Dequeue();
        }

        /// <summary>Wait until its greeting is over; what it was sent meanwhile is heard later.</summary>
        internal async Task GreetedAsync()
        {
            await SayAsync(new() { ["type"] = "ping" });
            var before = new List<Dictionary<string, object?>>();
            for (var frame = await HearAsync(); frame["type"] is not "pong"; frame = await HearAsync()) before.Add(frame);
            var later = _heard.ToList();
            _heard.Clear();
            foreach (var frame in before.Concat(later)) _heard.Enqueue(frame);
        }

        internal Task LeaveAsync() => socket.CloseAsync(WebSocketCloseStatus.NormalClosure, null, default);

        public void Dispose() => socket.Dispose();
    }

    private sealed class Stage(C100Server server, ManualClock clock) : IDisposable
    {
        private readonly Dictionary<string, Peer> _browsers = [];
        private readonly List<string> _questions = [];
        private Peer? _worker;
        private int _marks;

        private WorkerTermState State => server.Hub.Registry.Get(Id)!;

        internal async Task WorkerAsync(string? first)
        {
            var before = server.Hub.Registry.Get(Id)?.WorkerWs;
            var socket = new ClientWebSocket();
            socket.Options.SetRequestHeader("Authorization", "Bearer " + server.Config.Auth.WorkerBearerToken);
            await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/worker/{Id}/term"), default);
            _worker = new Peer(socket);
            Assert.Equal("snapshot_req", (await _worker.HearAsync())["type"]);
            Assert.NotSame(before, State.WorkerWs);
            if (first is null) return;
            await _worker.SayAsync(new() { ["type"] = "snapshot", ["screen"] = first });
            await UntilAsync(() => State.LastSnapshot is not null);
        }

        private static async Task UntilAsync(Func<bool> so)
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (!so()) await Task.Delay(2, limit.Token);
        }

        /// <summary>How often the worker was asked for somebody, up to a question that is no matter here.</summary>
        private async Task<int> AskedAsync()
        {
            await server.Hub.Presence.RequestAnalysisAsync(Id);
            var before = _questions.Count;
            for (var frame = await _worker!.HearAsync(); (string)frame["type"]! != "analyze_req"; frame = await _worker.HearAsync())
            {
                if (frame["type"] is not "snapshot_req" || frame["req_id"] is not string id || !id.StartsWith("join:", StringComparison.Ordinal)) continue;
                Assert.DoesNotContain(id, _questions);
                _questions.Add(id);
            }

            return _questions.Count - before;
        }

        private static async Task<List<string[]>> ShownAsync(Peer browser)
        {
            var shown = new List<string[]>();
            for (var frame = await browser.HearAsync(); frame.GetValueOrDefault("data") is not Mark; frame = await browser.HearAsync())
            {
                Assert.DoesNotContain("req_id", frame.Keys);
                if (frame["type"] is "snapshot") shown.Add(["snapshot", (string)frame["screen"]!]);
                else if (frame["type"] is "term") shown.Add(["term", (string)frame["data"]!]);
            }

            return shown;
        }

        internal async Task<(int Asked, string Shown, string Last, int Events)> StepAsync(JsonElement step)
        {
            if (step.TryGetProperty("joins", out var joins))
            {
                var browser = _browsers[joins.GetString()!] = new Peer(await server.BrowserAsync(server.AdminToken, Id));
                await browser.GreetedAsync();
            }
            else if (step.TryGetProperty("hijacks", out var hijacks))
            {
                await _browsers[hijacks.GetString()!].SayAsync(new() { ["type"] = "hijack_request" });
                while ((await _worker!.HearAsync())["type"] is not "control")
                {
                    // What it was asked before.
                }
            }
            else if (step.TryGetProperty("leaves", out var leaves))
            {
                _browsers.Remove(leaves.GetString()!, out var gone);
                await gone!.LeaveAsync();
                await UntilAsync(() => State.Browsers.Count == _browsers.Count);
                gone.Dispose();
            }
            else if (step.TryGetProperty("output", out var output)) await _worker!.PrintAsync(output.GetString()!);
            else if (step.TryGetProperty("screen", out var screen))
            {
                var answer = new Dictionary<string, object?> { ["type"] = "snapshot", ["screen"] = screen.GetString() };
                if (step.TryGetProperty("answers", out var to)) answer["req_id"] = to.ValueKind == JsonValueKind.Number ? _questions[to.GetInt32()] : to.GetString();
                await _worker!.SayAsync(answer);
            }
            else if (step.TryGetProperty("worker_again", out _)) await WorkerAsync(null);
            else clock.SetMonotonic(clock.Monotonic() + step.GetProperty("seconds").GetDouble());

            var asked = await AskedAsync();
            await _worker!.PrintAsync(Mark);
            _marks++;
            var shown = new SortedDictionary<string, List<string[]>>(StringComparer.Ordinal);
            foreach (var (name, browser) in _browsers)
            {
                if (await ShownAsync(browser) is { Count: > 0 } frames) shown[name] = frames;
            }

            await UntilAsync(() =>
            {
                lock (server.Hub.SharedLock) return State.Events.Count(IsMark) == _marks;
            });
            lock (server.Hub.SharedLock)
            {
                return (asked, JsonSerializer.Serialize(shown), (string)State.LastSnapshot!["screen"]!, State.Events.Count(one => one["type"] is "term" or "snapshot") - _marks);
            }
        }

        private static bool IsMark(Dictionary<string, object?> one) =>
            one["type"] is "term" && one["data"] is Dictionary<string, object?> data && data["data"] is Mark;

        public void Dispose()
        {
            _worker?.Dispose();
            foreach (var browser in _browsers.Values) browser.Dispose();
        }
    }

    [Fact]
    public async Task Whoever_joins_is_shown_the_present_screen_and_nobody_else()
    {
        Assert.Equal(ScreenForOne.LostAfterSeconds, Golden(Corpus, "lost_after_s").GetDouble());
        foreach (var scenario in Rows(Corpus, "scenarios", 10))
        {
            var clock = new ManualClock(1000);
            await using var server = await C100Server.StartAsync(new()
            {
                Clock = clock,
                Configure = config => config.Sessions = [new SessionDefinition { SessionId = Id, ConnectorType = "shell", AutoStart = false, InputMode = "hijack" }],
            });
            using var stage = new Stage(server, clock);
            await stage.WorkerAsync(Golden(Corpus, "first").GetString());
            foreach (var step in scenario.GetProperty("steps").EnumerateArray())
            {
                var expected = (step.GetProperty("asked").GetInt32(), JsonSerializer.Serialize(step.GetProperty("shown")), Text(step, "last")!, step.GetProperty("events").GetInt32());
                Assert.Equal((Text(scenario, "name"), step.GetRawText(), expected), (Text(scenario, "name"), step.GetRawText(), await stage.StepAsync(step)));
            }
        }
    }
}
