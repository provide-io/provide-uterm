//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text.Json;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.DeckMuxServices;

/// <summary>Who a page is told is there, with real sockets: people, however many tabs they have.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class DeckMuxTabsTests
{
    private const string TestMode = "UTERM_TEST_MODE";

    /// <summary>The next message of one of <paramref name="types"/>.</summary>
    private static async Task<JsonElement> NextAsync(WebSocket page, params string[] types)
    {
        while (await C100Server.NextMessageAsync(page) is { } text)
        {
            if (!text.Contains('{', StringComparison.Ordinal)) continue;
            var message = JsonDocument.Parse(text[text.IndexOf('{')..]).RootElement;
            if (types.Contains(message.GetProperty("type").GetString())) return message;
        }

        throw new InvalidOperationException("the page was closed");
    }

    private static async Task<List<string?>> PresentAsync(WebSocket page) =>
        [.. (await NextAsync(page, "presence_sync")).GetProperty("users").EnumerateArray().Select(user => user.GetProperty("user_id").GetString())];

    private static Task CloseAsync(ClientWebSocket page) =>
        page.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);

    [Fact]
    public async Task Somebody_leaves_with_the_last_of_their_tabs()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => { config.Sessions[^1].AutoStart = false; config.Sessions[^1].Presence = true; } });
        using var watcher = await server.BrowserAsync(server.Token("bob", "admin"));
        Assert.Equal(["/bob"], await PresentAsync(watcher));
        using var first = await server.BrowserAsync(server.Token("alice", "admin"));
        Assert.Equal(["/bob", "/alice"], await PresentAsync(first));
        using var second = await server.BrowserAsync(server.Token("alice", "admin"));
        Assert.Equal(["/bob", "/alice"], await PresentAsync(second));
        using var third = await server.BrowserAsync(server.Token("carol", "admin"));
        Assert.Equal(["/bob", "/alice", "/carol"], await PresentAsync(third));

        // Alice's first tab says nothing when it goes, so Carol is the first to leave.
        await CloseAsync(first);
        await CloseAsync(third);
        Assert.Equal("/carol", (await NextAsync(watcher, "presence_leave")).GetProperty("user_id").GetString());
        await CloseAsync(second);
        Assert.Equal("/alice", (await NextAsync(watcher, "presence_leave")).GetProperty("user_id").GetString());
    }

    /// <summary>All pages of a browser test have one login, and each is somebody of its own.</summary>
    [Fact]
    public async Task In_a_browser_test_every_tab_is_somebody()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => { config.Sessions[^1].AutoStart = false; config.Sessions[^1].Presence = true; } });
        var saved = Environment.GetEnvironmentVariable(TestMode);
        Environment.SetEnvironmentVariable(TestMode, "1");
        try
        {
            using var first = await server.BrowserAsync(server.AdminToken);
            Assert.Single(await PresentAsync(first));
            using var second = await server.BrowserAsync(server.AdminToken);
            Assert.Equal(2, (await PresentAsync(second)).Distinct().Count());
        }
        finally
        {
            Environment.SetEnvironmentVariable(TestMode, saved);
        }
    }

    [Fact]
    public async Task An_idle_handoff_returns_queued_keys_only_to_the_sender()
    {
        foreach (var row in SecurityCorpus.Rows("deckmux_hosted_golden.json", "cases", 2))
        {
            await using var server = await C100Server.StartAsync(new() { Configure = config =>
            {
                var session = config.Sessions[^1];
                session.AutoStart = false;
                session.Presence = true;
                session.AutoTransferIdleS = 1;
                session.KeystrokeQueue = SecurityCorpus.Text(row, "queue")!;
            } });
            using var first = await server.BrowserAsync(server.AdminToken);
            var config = (await NextAsync(first, "presence_sync")).GetProperty("config");
            Assert.Equal(1, config.GetProperty("auto_transfer_idle_s").GetInt32());
            Assert.True(config.GetProperty("keystroke_replay_confirm").GetBoolean());
            using var second = await server.BrowserAsync(server.Token("second", "admin"));
            _ = await PresentAsync(second);
            await SendAsync(first, new() { ["type"] = "control_request" });
            _ = await NextAsync(first, "control_transfer");
            _ = await NextAsync(second, "control_transfer");
            await SendAsync(second, new() { ["type"] = "queued_input", ["keys"] = SecurityCorpus.Text(row, "keys") });
            Assert.Equal(SecurityCorpus.Text(row, "display"), (await NextAsync(second, "presence_update")).GetProperty("queued_keys").GetString());
            var held = await NextAsync(first, "presence_update", "control_transfer");
            Assert.Equal("control_transfer", held.GetProperty("type").GetString());
            Assert.Equal(SecurityCorpus.Text(row, "public"), held.GetProperty("queued_keys").GetString());
            var got = await NextAsync(second, "control_transfer");
            Assert.Equal("auto_idle", got.GetProperty("reason").GetString());
            Assert.Equal(SecurityCorpus.Text(row, "transfer"), got.GetProperty("queued_keys").GetString());
        }
    }

    [Fact]
    public async Task Default_session_does_not_announce_a_deck()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
        using var tab = await server.BrowserAsync(server.AdminToken);
        Assert.False((await NextAsync(tab, "hello")).TryGetProperty("presence_enabled", out _));
        await SendAsync(tab, new() { ["type"] = "control_request" });
        await SendAsync(tab, new() { ["type"] = "ping" });
        var next = await NextAsync(tab, "control_transfer", "presence_sync", "pong");
        Assert.Equal("pong", next.GetProperty("type").GetString());
    }

    [Fact]
    public void Display_keeps_at_most_256_complete_characters()
    {
        var tail = string.Concat(Enumerable.Repeat("🙂", 256));
        Assert.Equal(tail, Provide.Uterm.Server.DeckKeys.Append("x", tail));
        Assert.Equal("↑↓→←↵↵⇥⌫⌫⎋", Provide.Uterm.Server.DeckKeys.Display("\x1b[A\x1b[B\x1b[C\x1b[D\r\n\t\b\x7f\x1b\x01"));
    }

    private static Task SendAsync(WebSocket socket, Dictionary<string, object?> values) =>
        socket.SendAsync(System.Text.Encoding.UTF8.GetBytes(Provide.Uterm.ControlChannel.ControlChannelCodec.EncodeControlFrame(values)),
            WebSocketMessageType.Text, true, default);
}
