//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// What a worker may send and what becomes of the rest. The values against
/// worker_link_golden.json, safefloat_golden.json and workerhello_golden.json, copies of
/// the TypeScript corpora recorded from Python; the frames against what Python's
/// <c>_build_worker_frame</c> answers for them.
/// </summary>
public sealed class WorkerFrameTests
{
    private const double Now = 7.5;

    private static Dictionary<string, object?> Map(string json) =>
        ControlChannelCodec.JsonElementToDictionary(JsonDocument.Parse(json).RootElement);

    [Fact]
    public void A_whole_number_is_read_as_in_the_reference()
    {
        foreach (var row in Rows("worker_link_golden.json", "safe_ints", 31))
        {
            // This port has no default with a fraction, and holds no more than 64 bits.
            if (!row.GetProperty("default").TryGetInt64(out var absent)) continue;
            var least = row.GetProperty("min_val") is { ValueKind: JsonValueKind.Number } floor ? floor.GetInt64() : (long?)null;
            var expected = row.GetProperty("result").TryGetInt64(out var held) ? held : long.MaxValue;
            var value = ControlChannelCodec.JsonElementToObject(row.GetProperty("value"));
            Assert.Equal((Text(row, "name"), expected), (Text(row, "name"), PyValue.Whole(value, absent, least)));
        }

        Assert.Equal(80, PyValue.Whole(double.PositiveInfinity, 80));
        Assert.Equal(80, PyValue.Whole(double.NaN, 80));
    }

    [Fact]
    public void A_number_is_read_as_in_the_reference()
    {
        const string file = "safefloat_golden.json";
        var absent = Golden(file, "default").GetDouble();
        foreach (var row in Rows(file, "values", 23))
        {
            var value = ControlChannelCodec.JsonElementToObject(row.GetProperty("value"));
            var result = row.GetProperty("result");
            var expected = result.ValueKind == JsonValueKind.Number ? result.GetDouble() : result.GetString() switch
            {
                "inf" => double.PositiveInfinity,
                "-inf" => double.NegativeInfinity,
                _ => double.NaN,
            };
            Assert.Equal((Text(row, "name"), expected), (Text(row, "name"), PyValue.Number(value, absent)));
        }
    }

    [Fact]
    public void A_hello_names_the_versions_as_in_the_reference()
    {
        foreach (var row in Rows("workerhello_golden.json", "hellos", 27))
        {
            var (least, most) = ProtocolContracts.ParseClientRange(ControlChannelCodec.JsonElementToDictionary(row.GetProperty("hello")));
            var (version, agreed) = ProtocolContracts.NegotiateProtocolVersion(least, most);
            var selected = row.GetProperty("selected") is { ValueKind: JsonValueKind.Number } number ? number.GetInt32() : (int?)null;
            Assert.Equal(
                (Text(row, "name"), row.GetProperty("client_min").GetInt32(), row.GetProperty("client_max").GetInt32(), selected),
                (Text(row, "name"), least, most, agreed ? version : null));
        }
    }

    [Theory]
    [InlineData(
        """{"type":"snapshot"}""",
        """{"type":"snapshot","screen":"","cursor":{"x":0,"y":0},"cols":80,"rows":25,"screen_hash":"","cursor_at_end":true,"has_trailing_space":false,"prompt_detected":null,"raw_tail":null,"ts":7.5,"chunks_read":null,"bytes_read":null}""")]
    [InlineData(
        """{"type":"snapshot","screen":"$ ","cursor":{"x":"3","y":1.0},"cols":"100","rows":0,"screen_hash":5,"cursor_at_end":0,"has_trailing_space":"no","prompt_detected":{"prompt_id":"p"},"raw_tail":"t","chunks_read":3,"bytes_read":true,"ts":"2.5","extra":1,"event_seq":99}""",
        """{"type":"snapshot","screen":"$ ","cursor":{"x":3,"y":1},"cols":100,"rows":25,"screen_hash":"5","cursor_at_end":false,"has_trailing_space":true,"prompt_detected":{"prompt_id":"p"},"raw_tail":"t","ts":2.5,"chunks_read":3,"bytes_read":null}""")]
    [InlineData(
        """{"type":"snapshot","screen":null,"cursor":null,"cols":40.9,"rows":-1,"screen_hash":null,"cursor_at_end":null,"ts":"soon"}""",
        """{"type":"snapshot","screen":"None","cursor":null,"cols":40,"rows":25,"screen_hash":"None","cursor_at_end":false,"has_trailing_space":false,"prompt_detected":null,"raw_tail":null,"ts":7.5,"chunks_read":null,"bytes_read":null}""")]
    [InlineData(
        """{"type":"snapshot","screen":["a",true,null,1.5,{"b":"it's"}],"cursor":{},"cols":"\u00b2","rows":"\u0663\u0660"}""",
        """{"type":"snapshot","screen":"['a', True, None, 1.5, {'b': \"it's\"}]","cursor":{},"cols":80,"rows":30,"screen_hash":"","cursor_at_end":true,"has_trailing_space":false,"prompt_detected":null,"raw_tail":null,"ts":7.5,"chunks_read":null,"bytes_read":null}""")]
    [InlineData("""{"type":"analysis"}""", """{"type":"analysis","formatted":"","raw":null,"ts":7.5}""")]
    [InlineData(
        """{"type":"analysis","formatted":7,"raw":{"a":[1]},"ts":3.25,"extra":1}""",
        """{"type":"analysis","formatted":"7","raw":{"a":[1]},"ts":3.25}""")]
    [InlineData(
        """{"type":"analysis","formatted":false,"raw":null,"ts":[]}""",
        """{"type":"analysis","formatted":"False","raw":null,"ts":7.5}""")]
    [InlineData("""{"type":"status"}""", """{"type":"status","ts":7.5}""")]
    [InlineData(
        """{"type":"status","state":"on","ts":null,"n":{"a":1}}""",
        """{"type":"status","state":"on","ts":null,"n":{"a":1}}""")]
    public void A_frame_is_built_anew_as_in_the_reference(string sent, string built)
    {
        var frame = WorkerFrame.Build(Map(sent), Now, out var error);
        Assert.Equal((built, ""), (ControlChannelCodec.MarshalCompact(frame!), error));
    }

    [Theory]
    [InlineData("""{"type":"snapshot","cursor":{"x":"abc","y":0}}""", "cursor.x: Input should be a valid integer, unable to parse string as an integer")]
    [InlineData("""{"type":"snapshot","cursor":{"x":null}}""", "cursor.x: Input should be a valid integer")]
    [InlineData("""{"type":"snapshot","cursor":{"x":1.5}}""", "cursor.x: Input should be a valid integer, got a number with a fractional part")]
    [InlineData("""{"type":"snapshot","cursor":[1,2]}""", "cursor: Input should be a valid dictionary")]
    [InlineData("""{"type":"snapshot","prompt_detected":"p"}""", "prompt_detected: Input should be a valid dictionary")]
    [InlineData("""{"type":"snapshot","raw_tail":5}""", "raw_tail: Input should be a valid string")]
    // Python hands these on as Infinity, which is no JSON: no browser can read it.
    [InlineData("""{"type":"snapshot","ts":"inf"}""", "ts: Input should be a finite number")]
    [InlineData("""{"type":"snapshot","prompt_detected":{"a":1e999}}""", "prompt_detected: Input should be a finite number")]
    [InlineData("""{"type":"analysis","raw":[{"a":-1e999}]}""", "raw: Input should be a finite number")]
    [InlineData("""{"type":"status","load":1e999}""", "load: Input should be a finite number")]
    public void A_frame_nobody_can_use_is_told_from_the_others(string sent, string reason)
    {
        var frame = WorkerFrame.Build(Map(sent), Now, out var error);
        Assert.Equal((null, reason), (frame, error));
    }

    /// <summary>A server with a worker connected to it, a browser that watches, and what was counted and logged.</summary>
    private sealed class Watched : IAsyncDisposable
    {
        public required C100Server Server { get; init; }
        public required ClientWebSocket Worker { get; init; }
        public required ClientWebSocket Browser { get; init; }
        public required ConcurrentQueue<string> Metrics { get; init; }
        public required ConcurrentQueue<string> Log { get; init; }

        public static async Task<Watched> StartAsync(string onInvalid = "drop")
        {
            var metrics = new ConcurrentQueue<string>();
            var log = new ConcurrentQueue<string>();
            var server = await C100Server.StartAsync(new C100Server.Options
            {
                Hub = hub =>
                {
                    hub.WorkerFrameOnInvalid = onInvalid;
                    hub.OnMetric = (name, _) => metrics.Enqueue(name);
                    hub.OnLog = (level, message) => log.Enqueue($"{level} {message}");
                },
            });
            var watched = new Watched
            {
                Server = server,
                Worker = new ClientWebSocket(),
                Metrics = metrics,
                Log = log,
                Browser = await server.BrowserAsync(server.AdminToken, "w"),
            };
            // The browser first: a worker's upgrade is answered before the hub tells of it,
            // so a browser that came after it could still be shown that, or not.
            await watched.ShownAsync("presence_sync");
            await server.Hub.BrowsersStartedAsync();
            watched.Worker.Options.SetRequestHeader("Authorization", "Bearer " + server.Config.Auth.WorkerBearerToken);
            await watched.Worker.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/worker/w/term"), CancellationToken.None);
            await watched.ShownAsync("worker_connected");
            return watched;
        }

        public Task SendAsync(string text) =>
            Worker.SendAsync(Encoding.UTF8.GetBytes(text), WebSocketMessageType.Text, true, CancellationToken.None);

        public Task SendFrameAsync(string json) => SendAsync($"\u0010\u0002{Encoding.UTF8.GetByteCount(json):x8}:{json}");

        /// <summary>The types a browser is shown up to and with the first <paramref name="last"/>, and that frame.</summary>
        public async Task<(List<string> Types, JsonElement Last)> ShownAsync(string last)
        {
            var types = new List<string>();
            while (true)
            {
                var message = await C100Server.NextMessageAsync(Browser) ?? throw new InvalidOperationException("the browser was closed");
                foreach (var chunk in new ControlFrameDecoder().Feed(message).OfType<ControlChunk>())
                {
                    var frame = JsonDocument.Parse(ControlChannelCodec.MarshalCompact(chunk.Control)).RootElement;
                    types.Add(frame.GetProperty("type").GetString()!);
                    if (types[^1] == last) return (types, frame);
                }
            }
        }

        /// <summary>What the worker is sent until it is closed, and how it is.</summary>
        public async Task<(List<string> Sent, WebSocketCloseStatus? Status, string? Reason)> EndAsync()
        {
            var sent = new List<string>();
            while (await C100Server.NextMessageAsync(Worker) is { } message) sent.Add(message);
            return (sent, Worker.CloseStatus, Worker.CloseStatusDescription);
        }

        public async ValueTask DisposeAsync()
        {
            Worker.Dispose();
            Browser.Dispose();
            await Server.DisposeAsync();
        }
    }

    private const string Rubbish = """{"type":"snapshot","screen":"bad","cursor":{"x":"abc","y":0}}""";

    [Fact]
    public async Task A_frame_nobody_can_use_is_dropped_and_the_worker_goes_on()
    {
        await using var s = await Watched.StartAsync();
        await s.SendFrameAsync(Rubbish);
        await s.SendFrameAsync("""{"type":"presence_leave","user_id":"u"}""");
        await s.SendFrameAsync("""{"no":"type"}""");
        await s.SendFrameAsync("""{"type":"worker_hello","input_mode":"open"}""");
        await s.SendFrameAsync("""{"type":"snapshot","screen":"good","secret":"x"}""");

        var (types, screen) = await s.ShownAsync("snapshot");
        // Neither what it cannot send nor its hello, which only changes the mode.
        Assert.Equal(["hijack_state", "snapshot"], types);
        Assert.Equal(("good", false), (screen.GetProperty("screen").GetString(), screen.TryGetProperty("secret", out _)));
        Assert.Equal("good", s.Server.Hub.Registry.Get("w")!.LastSnapshot!["screen"]);
        Assert.Single(s.Metrics, "ws_worker_frame_invalid_total");
        Assert.Contains(
            "debug ws_worker_frame_invalid_drop worker_id=w error=cursor.x: Input should be a valid integer, unable to parse string as an integer",
            s.Log);
    }

    [Fact]
    public async Task A_worker_that_sends_rubbish_is_closed_where_the_configuration_says_so()
    {
        await using var s = await Watched.StartAsync("reject");
        await s.SendFrameAsync(Rubbish);

        var (sent, status, reason) = await s.EndAsync();
        Assert.EndsWith("""{"type":"error","reason":"invalid_frame"}""", sent[^1]);
        Assert.Equal((WebSocketCloseStatus.InvalidMessageType, "invalid_frame"), (status, reason));
        Assert.Contains("worker_disconnected", (await s.ShownAsync("worker_disconnected")).Types);
        Assert.Single(s.Metrics, "ws_worker_frame_invalid_total");
        Assert.Contains(s.Log, line => line.StartsWith("warning ws_worker_frame_invalid_reject worker_id=w error=cursor.x: "));
    }

    [Fact]
    public async Task A_stream_that_cannot_be_read_closes_the_worker()
    {
        await using var s = await Watched.StartAsync();
        await s.SendAsync("\u0010\u000200000003:[1]");

        var (_, status, reason) = await s.EndAsync();
        Assert.Equal((WebSocketCloseStatus.InvalidMessageType, "control payload must be an object"), (status, reason));
        await s.ShownAsync("worker_disconnected");
        Assert.Contains("warning ws_worker_bad_stream worker_id=w: control payload must be an object raw_len=14", s.Log);
    }

    [Fact]
    public async Task A_worker_that_speaks_no_version_of_this_server_is_told_and_closed()
    {
        await using var s = await Watched.StartAsync();
        await s.SendFrameAsync("""{"type":"worker_hello","input_mode":"open","protocol":{"min":5,"max":9}}""");

        var (sent, status, reason) = await s.EndAsync();
        Assert.EndsWith(
            """{"type":"error","reason":"protocol_mismatch","client_min":5,"client_max":9,"server_min":1,"server_max":1}""", sent[^1]);
        Assert.Equal((WebSocketCloseStatus.ProtocolError, "protocol_mismatch"), (status, reason));
        Assert.Contains("warning worker_hello_protocol_mismatch worker_id=w client=[5,9] server=[1,1]", s.Log);
    }

    [Fact]
    public async Task A_status_is_shown_and_kept_and_an_analysis_is_shown()
    {
        await using var s = await Watched.StartAsync();
        await s.SendFrameAsync("""{"type":"status","state":"busy","ts":1.5}""");
        await s.SendFrameAsync("""{"type":"analysis","formatted":"fine","extra":1}""");

        var (types, analysis) = await s.ShownAsync("analysis");
        Assert.Equal(["status", "analysis"], types);
        Assert.Equal(["type", "formatted", "raw", "ts"], analysis.EnumerateObject().Select(one => one.Name));
        var kept = Assert.Single(s.Server.Hub.Registry.Get("w")!.Events, one => one["type"] is "worker_status");
        var status = (Dictionary<string, object?>)((Dictionary<string, object?>)kept["data"]!)["status"]!;
        Assert.Equal(("busy", 1.5), (status["state"], status["ts"]));
    }

    [Theory]
    [InlineData("status")]
    [InlineData("worker_hello")]
    [InlineData("snapshot")]
    [InlineData("nothing_known")]
    public async Task A_worker_that_was_replaced_is_heard_no_more(string type)
    {
        await using var s = await C100Server.StartAsync();
        var old = new RecordingWorker();
        Assert.True(s.Hub.Conn.RegisterWorker("w", old));
        Assert.True(s.Hub.Conn.RegisterWorker("w", new RecordingWorker()));
        var frame = new Dictionary<string, object?> { ["type"] = type, ["cursor"] = "rubbish" };
        Assert.False(await s.Server.ProcessWorkerChunkAsync("w", old, new ControlChunk(frame)));
        Assert.Empty(s.Hub.Registry.Get("w")!.Events);
    }

    /// <summary>A clock that lets something happen at the moment it is read.</summary>
    private sealed class EventfulClock : IClock
    {
        private readonly RealClock _real = new();

        public Action? OnRead { get; set; }

        public double Monotonic() => _real.Monotonic();

        public Task SleepAsync(double seconds, CancellationToken cancellationToken = default) =>
            _real.SleepAsync(seconds, cancellationToken);

        public double Wall()
        {
            var due = OnRead;
            OnRead = null;
            due?.Invoke();
            return _real.Wall();
        }
    }

    /// <summary>The frame was let in, and its worker replaced before it was built.</summary>
    [Theory]
    [InlineData("status")]
    [InlineData("snapshot")]
    public async Task A_frame_of_a_worker_replaced_meanwhile_is_not_kept(string type)
    {
        var clock = new EventfulClock();
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock),
        });
        var old = new RecordingWorker();
        Assert.True(s.Hub.Conn.RegisterWorker("w", old));
        clock.OnRead = () => Assert.True(s.Hub.Conn.RegisterWorker("w", new RecordingWorker()));
        Assert.False(await s.Server.ProcessWorkerChunkAsync("w", old, new ControlChunk(new() { ["type"] = type })));
        Assert.Null(clock.OnRead);
        Assert.Empty(s.Hub.Registry.Get("w")!.Events);
        Assert.Null(s.Hub.Registry.Get("w")!.LastSnapshot);
    }

    /// <summary>A worker whose socket takes nothing any more.</summary>
    private sealed class DeafWorker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
            Task.FromException(new WebSocketException("gone"));
    }

    [Fact]
    public async Task A_refused_worker_that_cannot_be_told_is_ended_all_the_same()
    {
        await using var s = await C100Server.StartAsync();
        var worker = new DeafWorker();
        Assert.True(s.Hub.Conn.RegisterWorker("w", worker));
        var hello = Map("""{"type":"worker_hello","protocol_version":7}""");
        Assert.False(await s.Server.ProcessWorkerChunkAsync("w", worker, new ControlChunk(hello)));
    }

    [Fact]
    public void What_becomes_of_rubbish_is_a_setting()
    {
        var path = Path.Combine(Path.GetTempPath(), "wf-" + Guid.NewGuid().ToString("N") + ".toml");
        try
        {
            File.WriteAllText(path, "worker_frame_on_invalid = \"reject\"\n");
            var config = ConfigLoader.Load(path);
            Assert.Equal("reject", config.WorkerFrameOnInvalid);
            Assert.Empty(config.Unserved);
        }
        finally
        {
            File.Delete(path);
        }

        Assert.Equal("drop", UtermServerConfig.Default().WorkerFrameOnInvalid);
        var made = UtermServerConfig.Default();
        made.Auth.Mode = "dev_token";
        made.WorkerFrameOnInvalid = "reject";
        Assert.Equal("reject", ServerFactory.CreateFromConfig(made).Server.HubForTests.WorkerFrameOnInvalid);
    }
}
