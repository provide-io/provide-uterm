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
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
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
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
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
}
