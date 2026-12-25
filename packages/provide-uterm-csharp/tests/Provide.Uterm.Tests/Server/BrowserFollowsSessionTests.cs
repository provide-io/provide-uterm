//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Tests.Coverage100;
using Xunit;

namespace Provide.Uterm.Tests.Server;

/// <summary>What a page on a session's socket is told, beyond the terminal's own output.</summary>
public sealed class BrowserFollowsSessionTests
{
    /// <summary>One browser of a session, reading its control frames.</summary>
    private sealed class Browser : IDisposable
    {
        private readonly ClientWebSocket _ws = new();
        private readonly ControlFrameDecoder _decoder = new();
        private readonly Queue<Dictionary<string, object?>> _frames = new();

        public static async Task<Browser> OpenAsync(C100Server s)
        {
            var browser = new Browser();
            browser._ws.Options.SetRequestHeader("Authorization", "Bearer " + s.AdminToken);
            await browser._ws.ConnectAsync(
                new Uri(s.BaseUrl.Replace("http://", "ws://", StringComparison.Ordinal) + "/ws/browser/demo/term"),
                CancellationToken.None);
            // The last of what a socket opens with; the ping's answer then marks the end of it.
            await browser.UntilAsync("hijack_state");
            await browser.SettleAsync();
            return browser;
        }

        public Task SendAsync(string type) => _ws.SendAsync(
            Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = type })),
            WebSocketMessageType.Text, true, CancellationToken.None);

        /// <summary>The frames up to and including the next one of <paramref name="type"/>.</summary>
        public async Task<List<Dictionary<string, object?>>> UntilAsync(string type)
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
            var seen = new List<Dictionary<string, object?>>();
            var buffer = new byte[65536];
            while (true)
            {
                while (_frames.TryDequeue(out var frame))
                {
                    seen.Add(frame);
                    if (frame["type"]?.ToString() == type) return seen;
                }

                var text = new StringBuilder();
                WebSocketReceiveResult part;
                do
                {
                    part = await _ws.ReceiveAsync(buffer, limit.Token);
                    text.Append(Encoding.UTF8.GetString(buffer, 0, part.Count));
                }
                while (!part.EndOfMessage);
                foreach (var control in _decoder.Feed(text.ToString()).OfType<ControlChunk>()) _frames.Enqueue(control.Control);
            }
        }

        /// <summary>The types of what arrived before the answer to a ping sent now.</summary>
        public async Task<List<string?>> SettleAsync()
        {
            await SendAsync("ping");
            return (await UntilAsync("pong")).Select(frame => frame["type"]?.ToString()).ToList();
        }

        public void Dispose() => _ws.Dispose();
    }

    [Theory]
    [InlineData("/api/sessions/demo/mode")]
    [InlineData("/worker/demo/input_mode")]
    public async Task A_change_of_mode_reaches_the_browsers(string route)
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        using var browser = await Browser.OpenAsync(s);
        foreach (var mode in new[] { "hijack", "open" })
        {
            (await http.PostAsync(route, C100Server.Json(new { input_mode = mode }))).EnsureSuccessStatusCode();
            var frames = await browser.UntilAsync("input_mode_changed");
            Assert.Equal(mode, frames[^1]["input_mode"]?.ToString());
            Assert.True(frames[^1].ContainsKey("ts"));
            frames = await browser.UntilAsync("hijack_state");
            Assert.Equal(mode, frames[^1]["input_mode"]?.ToString());
        }

        // A refused change is no news.
        var refused = await http.PostAsync(route, C100Server.Json(new { input_mode = "shared" }));
        Assert.Equal(422, (int)refused.StatusCode);
        Assert.Equal(["pong"], await browser.SettleAsync());
    }

    /// <summary>
    /// A page asks for the screen as soon as its socket opens; without an answer it
    /// is blank until the session prints something.
    /// </summary>
    [Fact]
    public async Task A_browser_that_asks_for_the_screen_gets_it()
    {
        await using var s = await C100Server.StartAsync();
        using var browser = await Browser.OpenAsync(s);
        await browser.SendAsync("snapshot_req");
        Assert.Contains("screen", (await browser.UntilAsync("snapshot"))[^1].Keys);
    }

    /// <summary>Another's request would disturb the holder of a lease, who waits for a prompt.</summary>
    [Fact]
    public async Task While_a_session_is_held_only_its_holder_gets_the_screen()
    {
        await using var s = await C100Server.StartAsync();
        using var http = s.Http(s.AdminToken);
        (await http.PostAsync("/worker/demo/input_mode", C100Server.Json(new { input_mode = "hijack" }))).EnsureSuccessStatusCode();
        using var holder = await Browser.OpenAsync(s);
        using var other = await Browser.OpenAsync(s);
        await holder.SendAsync("hijack_request");
        await other.UntilAsync("hijack_state");
        await holder.SettleAsync();

        await other.SendAsync("snapshot_req");
        Assert.DoesNotContain("snapshot", await other.SettleAsync());
        await holder.SendAsync("snapshot_req");
        Assert.Contains("snapshot", await holder.SettleAsync());
    }
}
