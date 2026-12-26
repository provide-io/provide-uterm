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
using Provide.Uterm.TunnelClient;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// A lease and the connections of workers and tunnels that come and go under it, against
/// testdata/workerlease_golden.json, whose generator says what a row tells.
/// </summary>
public sealed class WorkerLeaseGoldenTests
{
    private const string Corpus = "workerlease_golden.json";
    private const string Between = "in between";
    private const string Mark = "that is all";
    private static readonly string[] Told = ["worker_connected", "worker_disconnected"];

    /// <summary>The other end of a connection: a browser's, a worker's or a tunnel's.</summary>
    private sealed class Peer(ClientWebSocket socket, IWorkerWs end) : IDisposable
    {
        private readonly ControlFrameDecoder _decoder = new();
        private readonly List<JsonElement> _items = [];

        internal IWorkerWs End => end;

        internal ClientWebSocket Socket => socket;

        internal List<JsonElement> Controls { get; } = [];

        internal Task SayAsync(Dictionary<string, object?> frame) => end.IsTunnel
            ? socket.SendAsync(TunnelCodec.EncodeControl(frame), WebSocketMessageType.Binary, true, default)
            : socket.SendAsync(Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(frame)), WebSocketMessageType.Text, true, default);

        /// <summary>All that it was sent since it was last asked.</summary>
        internal async Task<List<JsonElement>> GotAsync()
        {
            await end.SendTextAsync(end.IsTunnel ? Mark : ControlChannelCodec.EncodeControlFrame(new() { ["type"] = Mark }));
            return await UntilAsync(Mark);
        }

        /// <summary>All that it is sent up to a frame of <paramref name="type"/>, which is not told.</summary>
        internal async Task<List<JsonElement>> UntilAsync(string type)
        {
            while (true)
            {
                var last = _items.FindIndex(item => item.EnumerateArray().Any(part => part.ToString() == type));
                if (last >= 0)
                {
                    var got = _items[..last];
                    _items.RemoveRange(0, last + 1);
                    return got;
                }

                var buffer = new byte[64 * 1024];
                using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
                var message = await socket.ReceiveAsync(buffer, limit.Token);
                Assert.NotEqual(WebSocketMessageType.Close, message.MessageType);
                _items.AddRange(Read(buffer[..message.Count], message.MessageType));
            }
        }

        private IEnumerable<JsonElement> Read(byte[] message, WebSocketMessageType type)
        {
            if (type == WebSocketMessageType.Binary)
            {
                var frame = TunnelCodec.DecodeFrame(message);
                return [Item("bytes", frame.Channel, Encoding.UTF8.GetString(frame.Payload))];
            }

            return _decoder.Feed(Encoding.UTF8.GetString(message)).Select(chunk =>
            {
                if (chunk is DataChunk data) return Item("text", data.Data);
                var frame = ((ControlChunk)chunk).Control;
                Controls.Add(JsonSerializer.SerializeToElement(frame));
                return (string)frame["type"]! switch
                {
                    "hijack_state" => Item("hijack_state", frame["owner"], frame["input_mode"]),
                    "error" => Item("error", frame["message"]),
                    var other => Item("frame", other, frame.GetValueOrDefault("action")),
                };
            });
        }

        internal async Task<int> EndedAsync()
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while ((await socket.ReceiveAsync(new byte[64 * 1024], limit.Token)).MessageType != WebSocketMessageType.Close)
            {
                // What it was sent before.
            }

            return (int)socket.CloseStatus!;
        }

        public void Dispose() => socket.Dispose();
    }

    private static JsonElement Item(params object?[] parts) => JsonSerializer.SerializeToElement(parts);

    private static JsonElement List(IEnumerable<JsonElement> items) => JsonSerializer.SerializeToElement(items);

    private static async Task UntilAsync(Func<bool> so)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (!so()) await Task.Delay(2, limit.Token);
    }

    private static Task<C100Server> StartAsync() => C100Server.StartAsync(new()
    {
        Configure = config => config.Sessions =
        [
            new SessionDefinition { SessionId = "s1", ConnectorType = "shell", AutoStart = false, Owner = "admin", Visibility = "private" },
        ],
    });

    private static WorkerTermState State(C100Server server) => server.Hub.Registry.Get("s1")!;

    private static async Task<Peer> WorkerAsync(C100Server server, string kind, Peer? browser)
    {
        var before = server.Hub.Registry.Get("s1")?.WorkerWs;
        var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization", "Bearer " + server.Config.Auth.WorkerBearerToken);
        await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}{(kind == "tunnel" ? "/tunnel/s1" : "/ws/worker/s1/term")}"), default);
        await UntilAsync(() => server.Hub.Registry.Get("s1")?.WorkerWs is { } now && !ReferenceEquals(now, before));
        return new Peer(socket, State(server).WorkerWs!);
    }

    private static async Task<(JsonElement Answer, string Id)> AskAsync(C100Server server, HttpClient http, Peer stands, string what, string id)
    {
        var body = what switch
        {
            "acquire" => """{"owner": "two"}""",
            "heartbeat" => """{"lease_s": 60}""",
            "send" => """{"keys": "x"}""",
            _ => "{}",
        };
        var (status, answer) = await SendAsync(http, "POST", "/worker/s1/hijack/" + (what == "acquire" ? what : $"{id}/{what}"), body);
        var said = new
        {
            ask = what,
            status,
            error = status == 200 ? null : Text(answer, "error"),
            got = List(await stands.GotAsync()),
        };
        return (JsonSerializer.SerializeToElement(said), status == 200 && what == "acquire" ? Text(answer, "hijack_id")! : id);
    }

    private static async Task<JsonElement> ByBrowserAsync(Peer browser, Peer stands, string what)
    {
        await browser.SayAsync(what == "input" ? new() { ["type"] = what, ["data"] = "x" } : new() { ["type"] = "hijack_" + what });
        await browser.SayAsync(new() { ["type"] = "ping" });
        var gets = await browser.UntilAsync("pong");
        return JsonSerializer.SerializeToElement(new { ask = what, gets = List(gets), got = List(await stands.GotAsync()) });
    }

    /// <summary>Say what it wants, and see that it was heard: what it prints then is shown to the browser.</summary>
    private static async Task<List<JsonElement>> HelloAsync(Peer peer, string? mode, Peer browser)
    {
        if (mode is not null && peer.End.IsTunnel) await peer.SayAsync(new() { ["type"] = "open", ["input_mode"] = mode, ["tunnel_type"] = "terminal" });
        if (mode is not null && !peer.End.IsTunnel) await peer.SayAsync(new() { ["type"] = "worker_hello", ["input_mode"] = mode });
        var heard = Guid.NewGuid().ToString("N");
        await (peer.End.IsTunnel
            ? peer.Socket.SendAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, Encoding.UTF8.GetBytes(heard)), WebSocketMessageType.Binary, true, default)
            : peer.Socket.SendAsync(Encoding.UTF8.GetBytes(heard), WebSocketMessageType.Text, true, default));
        return await browser.UntilAsync(heard);
    }

    private static async Task<Dictionary<string, object?>> RowAsync(JsonElement recorded)
    {
        var (first, taken, how, then) = (Text(recorded, "first")!, Text(recorded, "taken")!, Text(recorded, "how")!, Text(recorded, "then"));
        var row = new Dictionary<string, object?> { ["first"] = first, ["taken"] = taken, ["how"] = how, ["then"] = then, ["says"] = Text(recorded, "says") };
        await using var server = await StartAsync();
        using var http = server.Http(server.AdminToken);
        var browserSocket = await server.BrowserAsync(server.AdminToken, "s1");
        await UntilAsync(() => server.Hub.Registry.Get("s1")?.Browsers.Count > 0);
        using var browser = new Peer(browserSocket, (IWorkerWs)State(server).Browsers.Keys.Single());
        var stands = await WorkerAsync(server, first, browser);
        await HelloAsync(stands, "hijack", browser);
        await stands.GotAsync();
        var held = new Held(stands.End);
        var id = "";
        if (taken == "rest")
        {
            var (_, answer) = await SendAsync(http, "POST", "/worker/s1/hijack/acquire", """{"owner": "me", "lease_s": 60}""");
            id = Text(answer, "hijack_id")!;
        }
        else if (how == Between)
        {
            lock (server.Hub.SharedLock) State(server).WorkerWs = held;
            await browser.SayAsync(new() { ["type"] = "hijack_request" });
            await held.Told.Task.WaitAsync(TimeSpan.FromSeconds(20));
        }
        else
        {
            await browser.SayAsync(new() { ["type"] = "hijack_request" });
            await UntilAsync(() => State(server).HijackOwner is not null);
            await browser.UntilAsync("hijack_state");
        }

        row["first_got"] = List(await stands.GotAsync());
        await browser.GotAsync();
        if (how == "expired")
        {
            lock (server.Hub.SharedLock)
            {
                if (taken == "rest") State(server).HijackSession!.LeaseExpiresAt = 0;
                else State(server).HijackOwnerExpiresAt = 0;
            }
        }

        if (how == "gone")
        {
            await stands.Socket.CloseAsync(WebSocketCloseStatus.NormalClosure, null, default);
            await UntilAsync(() => State(server).WorkerWs is null);
        }

        if (then is not null)
        {
            var before = stands;
            var comes = WorkerAsync(server, then, browser);
            if (how == Between)
            {
                // It has to wait for the pause, so no one but the first can have been told.
                await UntilAsync(() => State(server).DisconnectResumeCompletion is not null);
                Assert.Same(held, State(server).WorkerWs);
                held.GoOn.SetResult();
            }

            stands = await comes;
            var watched = await browser.UntilAsync("worker_connected");
            watched.Add(Item("frame", "worker_connected", null));
            var told = then == "worker" ? await stands.UntilAsync("snapshot_req") : [];
            if (then == "worker") told.Add(Item("frame", "snapshot_req", null));
            told.AddRange(await stands.GotAsync());
            row["then_got"] = List(told);
            row["first_ended"] = how == "gone" ? null : await before.EndedAsync();
            before.Dispose();
            watched.AddRange(await HelloAsync(stands, Text(recorded, "says"), browser));
            if (how == Between)
            {
                // Hello's marker fences the replacement worker. The browser's
                // hijack_request can still be broadcasting its own state, so
                // fence that receive loop too before measuring the next input.
                await browser.SayAsync(new() { ["type"] = "ping" });
                watched.AddRange(await browser.UntilAsync("pong"));
            }

            row["then_got_after_hello"] = List(await stands.GotAsync());
            row["watcher_got"] = List(watched.Where(item => item[0].GetString() == "hijack_state" || Told.Contains(item[1].GetString())));
        }

        row["mode"] = State(server).InputMode;
        var leased = server.Hub.IsHijacked(State(server));
        row["leased"] = leased;
        var asked = new List<JsonElement>();
        foreach (var what in taken == "rest" ? ["heartbeat", "send", "step", "acquire", "release"] : leased ? new[] { "acquire" } : [])
        {
            asked.Add((await AskAsync(server, http, stands, what, id)).Answer);
        }

        foreach (var what in taken == "rest" ? [] : new[] { "input", "step", "release" }) asked.Add(await ByBrowserAsync(browser, stands, what));
        row["asked"] = asked;
        if (then == "worker" && leased)
        {
            var pause = Assert.Single(stands.Controls, frame => frame.TryGetProperty("action", out var action) && action.GetString() == "pause").EnumerateObject().ToDictionary(field => field.Name, field => field.Value);
            Assert.True(pause.Remove("ts"));
            if (taken == "rest") Assert.Equal(id, pause["hijack_id"].GetString());
            pause.Remove("hijack_id");
            row["pause"] = pause;
        }

        stands.Dispose();
        return row;
    }

    /// <summary>A worker that takes its time with the pause.</summary>
    private sealed class Held(IWorkerWs worker) : IWorkerWs
    {
        internal TaskCompletionSource Told { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        internal TaskCompletionSource GoOn { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public bool IsTunnel => worker.IsTunnel;

        public void Replaced() => worker.Replaced();

        public async Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            await worker.SendTextAsync(payload, cancellationToken);
            Told.TrySetResult();
            await GoOn.Task;
        }
    }

    /// <summary>
    /// The reference lets the newcomer stand at once and tells it of the lease afterwards; here it
    /// waits, so that it is told before it stands. What everybody gets is the same, not the order.
    /// </summary>
    private static string AnyOrder(JsonElement row)
    {
        var fields = row.EnumerateObject().ToDictionary(field => field.Name, field => field.Value.GetRawText());
        foreach (var name in new[] { "then_got", "watcher_got" })
        {
            fields[name] = string.Join('\n', row.GetProperty(name).EnumerateArray().Select(item => item.GetRawText()).Order(StringComparer.Ordinal));
        }

        return JsonSerializer.Serialize(fields.OrderBy(field => field.Key, StringComparer.Ordinal).ToDictionary());
    }

    public static TheoryData<int> Numbers => [.. Enumerable.Range(0, 48)];

    [Theory]
    [MemberData(nameof(Numbers))]
    public async Task A_lease_lives_on_whoever_comes_and_goes(int number)
    {
        var recorded = Rows(Corpus, "rows", 48)[number];
        var row = JsonSerializer.SerializeToElement(await RowAsync(recorded));
        if (Text(recorded, "how") == Between)
        {
            recorded = JsonSerializer.SerializeToElement(recorded);
            Assert.Equal(AnyOrder(recorded), AnyOrder(row));
            return;
        }

        Assert.True(JsonElement.DeepEquals(recorded, row), $"{recorded.GetRawText()}\n{row.GetRawText()}");
    }

    private sealed class NeverSteps : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => payload.Contains("step", StringComparison.Ordinal)
            ? Task.FromException(new WebSocketException("is closed"))
            : Task.CompletedTask;
    }

    [Fact]
    public async Task A_browser_hears_that_a_step_reached_no_worker()
    {
        await using var server = await StartAsync();
        var browserSocket = await server.BrowserAsync(server.AdminToken, "s1");
        await UntilAsync(() => server.Hub.Registry.Get("s1")?.Browsers.Count > 0);
        using var browser = new Peer(browserSocket, (IWorkerWs)State(server).Browsers.Keys.Single());
        await server.Hub.Conn.RegisterWorkerAsync("s1", new NeverSteps());
        await browser.SayAsync(new() { ["type"] = "hijack_request" });
        await UntilAsync(() => State(server).HijackOwner is not null);
        await browser.UntilAsync("hijack_state");

        await browser.SayAsync(new() { ["type"] = "hijack_step" });

        await browser.UntilAsync("No worker connected for this session.");
    }
}
