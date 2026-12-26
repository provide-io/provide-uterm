//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// What comes of a frame that nobody can read, over the sockets of a worker, a tunnel and
/// a viewer, against testdata/workerframes_golden.json, a copy of the TypeScript corpus
/// that is recorded from Python.
/// </summary>
public sealed class WorkerFrameSocketTests
{
    private const string Corpus = "workerframes_golden.json";

    [Theory]
    [InlineData("worker", 19)]
    [InlineData("tunnel_http", 21)]
    [InlineData("tunnel_control", 12)]
    public async Task One_bad_frame_ends_nothing(string section, int count)
    {
        var said = Golden(Corpus, "still_here").GetString()!;
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Clock = new ManualClock(Golden(Corpus, "now").GetDouble()),
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: hub.Clock),
        });
        var number = 0;
        foreach (var row in Rows(Corpus, section, count))
        {
            var id = $"w{number++}";
            var payload = Encoding.UTF8.GetBytes(Text(row, "payload")!);
            using var worker = await WorkerAsync(s, section == "worker" ? $"/ws/worker/{id}/term" : $"/tunnel/{id}");
            while (s.Hub.Registry.Get(id)?.WorkerWs is null) await Task.Delay(5);
            using var viewer = await s.BrowserAsync(s.AdminToken, id);
            var state = "";
            while (state != "hijack_state") state = (string)(await FramesAsync(viewer))[^1]["type"]!;
            await s.Hub.BrowsersStartedAsync();

            if (section == "worker")
            {
                await worker.SendAsync(
                    Encoding.UTF8.GetBytes($"\u0010\u0002{payload.Length:x8}:{Text(row, "payload")}"), WebSocketMessageType.Text, true, default);
                if (row.GetProperty("closed").ValueKind == JsonValueKind.Null) await worker.SendAsync(Encoding.UTF8.GetBytes(said), WebSocketMessageType.Text, true, default);
            }
            else
            {
                var channel = section == "tunnel_http" ? TunnelProtocol.ChannelHttp : TunnelProtocol.ChannelControl;
                await worker.SendAsync(TunnelCodec.EncodeFrame(channel, payload), WebSocketMessageType.Binary, true, default);
                await worker.SendAsync(
                    TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, Encoding.UTF8.GetBytes(said)), WebSocketMessageType.Binary, true, default);
            }

            var seen = new List<Dictionary<string, object?>>();
            var over = false;
            while (!over)
            {
                foreach (var frame in await FramesAsync(viewer))
                {
                    over = frame.GetValueOrDefault("type") is "worker_disconnected" || Equals(frame.GetValueOrDefault("data"), said);
                    if (over) Assert.Equal((id, row.GetProperty("closed").ValueKind != JsonValueKind.Null), (id, frame["type"] is "worker_disconnected"));

                    // Not of the frame: who else is here, and that the worker came, which is
                    // said a moment after it is registered and so may still reach this viewer.
                    else if (frame.GetValueOrDefault("type") is not ("presence_sync" or "worker_connected")) seen.Add(frame);
                }
            }

            var actual = JsonSerializer.SerializeToElement(seen);
            Assert.True(JsonElement.DeepEquals(row.GetProperty("viewer"), actual), $"{Text(row, "name")}\nexpected {row.GetProperty("viewer")}\nactual   {actual}");
            if (row.GetProperty("closed") is { ValueKind: JsonValueKind.Number } closed)
            {
                while (await C100Server.NextMessageAsync(worker) is not null) { }
                Assert.Equal(closed.GetInt32(), (int)worker.CloseStatus!.Value);
            }
        }
    }

    /// <summary>The bytes of a character may come in two frames of their channel, and wait until they do.</summary>
    [Fact]
    public async Task A_tunnel_shows_the_characters_that_it_was_sent()
    {
        await using var s = await C100Server.StartAsync(new() { Hub = hub => hub.MaxEventDataChars = Golden(Corpus, "event_chars").GetInt32() });
        var number = 0;
        foreach (var row in Rows(Corpus, "tunnel_data", 27))
        {
            var id = $"d{number++}";
            using var agent = await WorkerAsync(s, $"/tunnel/{id}");
            while (s.Hub.Registry.Get(id)?.WorkerWs is null) await Task.Delay(5);
            using var viewer = await s.BrowserAsync(s.AdminToken, id);
            while (await C100Server.NextMessageAsync(viewer) is { } greeting && !greeting.Contains("\"hijack_state\"", StringComparison.Ordinal)) { }
            await s.Hub.BrowsersStartedAsync();
            foreach (var frame in row.GetProperty("frames").EnumerateArray())
            {
                var bytes = TunnelCodec.EncodeFrame(
                    frame.GetProperty("channel").GetByte(), Convert.FromHexString(Text(frame, "hex")!), frame.GetProperty("flags").GetByte());
                await agent.SendAsync(bytes, WebSocketMessageType.Binary, true, default);
            }

            var last = "\"worker_disconnected\"";
            if (row.GetProperty("ends").GetBoolean())
            {
                await agent.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, null, default);
            }
            else
            {
                last = "\"hijack_state\"";
                await agent.SendAsync(
                    TunnelCodec.EncodeFrame(TunnelProtocol.ChannelControl, """{"type":"open","input_mode":"open"}"""u8.ToArray()),
                    WebSocketMessageType.Binary, true, default);
            }

            var shown = "";
            while (await C100Server.NextMessageAsync(viewer) is { } message && !message.Contains(last, StringComparison.Ordinal))
            {
                shown += string.Concat(new ControlFrameDecoder().Feed(message).OfType<DataChunk>().Select(chunk => chunk.Data));
            }

            var kept = string.Concat(s.Hub.Registry.Get(id)!.Events.Where(one => (string?)one["type"] == "term")
                .Select(one => ((IReadOnlyDictionary<string, object?>)one["data"]!)["data"]));
            Assert.Equal((Text(row, "name"), Text(row, "shown"), Text(row, "kept")), (Text(row, "name"), shown, kept));
        }
    }

    /// <summary>What keeps a session that nobody watches from being disconnected for its silence.</summary>
    [Fact]
    public async Task What_a_worker_or_a_tunnel_does_is_activity_as_recorded()
    {
        await using var s = await C100Server.StartAsync();
        var number = 0;
        foreach (var row in Rows(Corpus, "activity", 10))
        {
            var (id, isTunnel) = ($"a{number++}", Text(row, "door") == "tunnel");
            using var viewer = await s.BrowserAsync(s.AdminToken, id);
            await HeardAsync("hijack_state");
            var state = s.Hub.Registry.Get(id)!;
            state.LastActivityAt = 0;
            using var worker = await WorkerAsync(s, isTunnel ? $"/tunnel/{id}" : $"/ws/worker/{id}/term");
            await HeardAsync("worker_connected");
            if (Text(row, "sent") is { } sent)
            {
                state.LastActivityAt = 0;
                await SayAsync(isTunnel ? Convert.FromHexString(sent) : Encoding.UTF8.GetBytes(sent));
                // What comes behind it is told to the viewer, and is no activity.
                await SayAsync(isTunnel
                    ? TunnelCodec.EncodeFrame(TunnelProtocol.ChannelControl, """{"type":"open","input_mode":"open"}"""u8)
                    : Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(new() { ["type"] = "worker_hello", ["input_mode"] = "open" })));
                await HeardAsync("hijack_state");
            }

            Assert.Equal((row.GetRawText(), row.GetProperty("counts").GetBoolean()), (row.GetRawText(), state.LastActivityAt > 0));

            async Task HeardAsync(string type)
            {
                while (await C100Server.NextMessageAsync(viewer) is { } message && !message.Contains($"\"{type}\"", StringComparison.Ordinal))
                {
                    // Something else.
                }
            }

            Task SayAsync(byte[] bytes) =>
                worker.SendAsync(bytes, isTunnel ? WebSocketMessageType.Binary : WebSocketMessageType.Text, true, default);
        }
    }

    /// <summary>Whoever watches keeps the session as long as they do, and it is idle from when the last one has left.</summary>
    [Fact]
    public async Task What_a_browser_does_is_activity_and_so_is_that_it_leaves()
    {
        await using var s = await C100Server.StartAsync();
        using var browser = await s.BrowserAsync(s.AdminToken, "b");
        var state = s.Hub.Registry.Get("b")!;
        Assert.True(state.LastActivityAt > 0);
        foreach (var (type, counts) in new[] { ("ping", false), ("input", true), ("hijack_request", true), ("hijack_release", true) })
        {
            state.LastActivityAt = 0;
            foreach (var told in new HashSet<string> { type, "ping" })
            {
                var message = ControlChannelCodec.EncodeControlFrame(new() { ["type"] = told });
                await browser.SendAsync(Encoding.UTF8.GetBytes(message), WebSocketMessageType.Text, true, default);
            }

            while (await C100Server.NextMessageAsync(browser) is { } answer && !answer.Contains("\"pong\"", StringComparison.Ordinal))
            {
                // Something else.
            }

            Assert.Equal((type, counts), (type, state.LastActivityAt > 0));
        }

        state.LastActivityAt = 0;
        await browser.CloseAsync(WebSocketCloseStatus.NormalClosure, null, default);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (state.Browsers.Count > 0) await Task.Delay(5, limit.Token);
        Assert.True(state.LastActivityAt > 0);
    }

    private static async Task<ClientWebSocket> WorkerAsync(C100Server s, string path)
    {
        var worker = new ClientWebSocket();
        worker.Options.SetRequestHeader("Authorization", "Bearer " + s.Config.Auth.WorkerBearerToken);
        await worker.ConnectAsync(new Uri($"ws{s.BaseUrl[4..]}{path}"), CancellationToken.None);
        return worker;
    }

    private static async Task<List<Dictionary<string, object?>>> FramesAsync(ClientWebSocket viewer) =>
        [.. new ControlFrameDecoder().Feed((await C100Server.NextMessageAsync(viewer))!).Select(chunk => chunk is ControlChunk control
            ? control.Control
            : new Dictionary<string, object?> { ["type"] = "term", ["data"] = ((DataChunk)chunk).Data })];
}
