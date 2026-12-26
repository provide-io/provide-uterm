//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Http.Json;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Hub;

/// <summary>What somebody types stays text all the way to the worker, whatever is in it.</summary>
public sealed class TypedTextTests
{
    private static readonly string Frame =
        ControlChannelCodec.EncodeControlFrame(new() { ["type"] = "control", ["action"] = "pause", ["forged"] = true });

    private static async Task<(C100Server Server, ClientWebSocket Worker)> StartAsync(string mode, double inputRate = 1000)
    {
        var server = await C100Server.StartAsync(new()
        {
            Configure = config => (config.Sessions[^1].AutoStart, config.Sessions[^1].InputMode) = (false, mode),
            Hub = hub => hub.BrowserRateLimitPerSec = inputRate,
        });
        var worker = new ClientWebSocket();
        worker.Options.SetRequestHeader("Authorization", "Bearer " + server.Config.Auth.WorkerBearerToken);
        await worker.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/worker/{C100Server.Session}/term"), CancellationToken.None);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (server.Hub.Registry.Get(C100Server.Session)?.WorkerWs is null) await Task.Delay(5, limit.Token);
        return (server, worker);
    }

    private static Task SayAsync(WebSocket socket, string message) =>
        socket.SendAsync(Encoding.UTF8.GetBytes(message), WebSocketMessageType.Text, true, CancellationToken.None);

    /// <summary>What the worker reads up to <paramref name="end"/>: the text, and the forged messages.</summary>
    private static async Task<(string Typed, List<string> Obeyed)> ReadAsync(WebSocket worker, string end)
    {
        var (typed, obeyed, decoder) = ("", new List<string>(), new ControlFrameDecoder());
        while (!typed.EndsWith(end, StringComparison.Ordinal))
        {
            var message = await C100Server.NextMessageAsync(worker) ?? throw new IOException("the worker was sent away");
            foreach (var chunk in decoder.Feed(message))
            {
                if (chunk is DataChunk data) typed += data.Data;
                if (chunk is ControlChunk control && control.Control.ContainsKey("forged")) obeyed.Add(JsonSerializer.Serialize(control.Control));
            }
        }

        return (typed, obeyed);
    }

    /// <summary>A message for the server itself, which it does not pass on: only its own words reach the worker.</summary>
    [Fact]
    public async Task A_viewer_cannot_send_the_worker_a_message_behind_a_text()
    {
        var (server, worker) = await StartAsync("open");
        await using (server)
        using (worker)
        {
            var browser = await server.BrowserAsync(server.AdminToken);
            await SayAsync(browser, "x" + Frame + "y");
            await SayAsync(browser, "\u0010\u0010" + Frame[1..] + "\u0010");
            await SayAsync(browser, "\u0010!");
            var (typed, obeyed) = await ReadAsync(worker, "!");
            Assert.Empty(obeyed);
            Assert.Equal("xy" + Frame + "\u0010!", typed);
        }
    }

    [Fact]
    public async Task A_typed_message_is_typed_like_a_text()
    {
        var (server, worker) = await StartAsync("open");
        await using (server)
        using (worker)
        {
            var browser = await server.BrowserAsync(server.AdminToken);
            foreach (var data in new object?[] { "ls", 7, "", "\u0010!" })
            {
                await SayAsync(browser, ControlChannelCodec.EncodeControlFrame(new() { ["type"] = "input", ["data"] = data }));
            }

            Assert.Equal("ls7\u0010!", (await ReadAsync(worker, "!")).Typed);
        }
    }

    [Fact]
    public async Task The_holder_of_a_lease_cannot_send_the_worker_a_message_as_keys()
    {
        var (server, worker) = await StartAsync("hijack");
        await using (server)
        using (worker)
        {
            using var http = server.Http(server.AdminToken);
            var acquired = await http.PostAsJsonAsync($"/worker/{C100Server.Session}/hijack/acquire", new { owner = "op", lease_s = 60 });
            var lease = (await acquired.Content.ReadFromJsonAsync<JsonElement>()).GetProperty("hijack_id").GetString();
            var sent = await http.PostAsJsonAsync($"/worker/{C100Server.Session}/hijack/{lease}/send", new { keys = Frame + "\u0010!" });
            Assert.True(sent.IsSuccessStatusCode, sent.StatusCode.ToString());
            var (typed, obeyed) = await ReadAsync(worker, "!");
            Assert.Empty(obeyed);
            Assert.Equal(Frame + "\u0010!", typed);
        }
    }

    /// <summary>The budget for keystrokes is one for texts too, not only for what comes as a message.</summary>
    [Fact]
    public async Task Whoever_types_too_fast_is_told_so()
    {
        var (server, worker) = await StartAsync("open", inputRate: 2);
        await using (server)
        using (worker)
        {
            var browser = await server.BrowserAsync(server.AdminToken);
            for (var i = 0; i < 30; i++) await SayAsync(browser, "x");
            string? message;
            do
            {
                message = await C100Server.NextMessageAsync(browser);
            }
            while (message is not null && !message.Contains("rate_limited", StringComparison.Ordinal));

            Assert.NotNull(message);
        }
    }

    [Fact]
    public async Task A_stream_that_makes_no_sense_ends_the_connection()
    {
        var (server, worker) = await StartAsync("open");
        await using (server)
        using (worker)
        {
            var browser = await server.BrowserAsync(server.AdminToken);
            await SayAsync(browser, "x\u0010y");
            while (await C100Server.NextMessageAsync(browser) is not null)
            {
            }

            Assert.Equal(WebSocketCloseStatus.InvalidMessageType, browser.CloseStatus);
        }
    }
}
