//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net.WebSockets;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Hub;

/// <summary>Browsers on real sockets that come late, read slowly or say nothing.</summary>
public sealed class SlowBrowserSocketTests
{
    private const string Session = C100Server.Session;

    private static Dictionary<string, object?> Output(string text) => new() { ["type"] = "term", ["data"] = text };

    private static void Shows(C100Server server, string screen) =>
        server.Hub.Registry.Get(Session)!.LastSnapshot = new() { ["type"] = "snapshot", ["screen"] = screen };

    /// <summary>What a browser reads, up to the first that <paramref name="last"/> is true for, or to the close.</summary>
    private static async Task<List<string>> ReadToAsync(WebSocket browser, Func<string, bool> last)
    {
        var got = new List<string>();
        while (await C100Server.NextMessageAsync(browser) is { } message)
        {
            got.Add(message);
            if (last(message)) break;
        }

        return got;
    }

    /// <summary>A browser that has been greeted: from here on it is sent all that the session prints.</summary>
    private static async Task<WebSocket> GreetedAsync(C100Server server, string token, bool smallWindow = false)
    {
        var browser = await server.BrowserAsync(token, smallWindow: smallWindow);
        await ReadToAsync(browser, IsScreen);
        await server.Hub.BrowsersStartedAsync();
        return browser;
    }

    private static bool IsScreen(string message) => message.Contains("\"type\":\"snapshot\"", StringComparison.Ordinal);

    [Fact]
    public async Task A_browser_that_comes_later_is_shown_the_screen_and_the_output_after_it()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            // The session prints while the browser is greeted.
            Deps = (config, hub) => C100Server.Default(
                config, hub, browserSetup: () => hub.Conn.BroadcastToBrowsersAsync(Session, Output("and more"))),
        });
        var worker = new RecordingWorker();
        server.Hub.Conn.RegisterWorker(Session, worker);
        Shows(server, "$ ls");
        var got = await ReadToAsync(await server.BrowserAsync(server.AdminToken), message => message == "and more");
        Assert.Contains("$ ls", Assert.Single(got, IsScreen), StringComparison.Ordinal);
        Assert.True(got.FindIndex(IsScreen) == got.Count - 2);
        Assert.True(SpinWait.SpinUntil(() => worker.Requests == 1, TimeSpan.FromSeconds(10)));
    }

    [Fact]
    public async Task A_worker_that_showed_no_screen_yet_is_asked_for_one()
    {
        const string other = "without-a-program";
        await using var server = await C100Server.StartAsync();
        var worker = new RecordingWorker();
        server.Hub.Conn.RegisterWorker(other, worker);
        var browser = await server.BrowserAsync(server.AdminToken, other);
        await browser.SendAsync(
            "\u0010\u00020000000f:{\"type\":\"ping\"}"u8.ToArray(), WebSocketMessageType.Text, true, CancellationToken.None);
        var got = await ReadToAsync(browser, message => message.Contains("\"pong\"", StringComparison.Ordinal));
        Assert.DoesNotContain(got, IsScreen);
        Assert.Equal(1, worker.Requests);
    }

    [Fact]
    public async Task A_browser_that_does_not_read_is_no_burden_to_the_other()
    {
        await using var server = await C100Server.StartAsync();
        var worker = new RecordingWorker();
        server.Hub.Conn.RegisterWorker(Session, worker);
        Shows(server, "$ ls");
        var slow = await GreetedAsync(server, server.AdminToken, smallWindow: true);
        var quick = await GreetedAsync(server, server.AdminToken);
        // They were shown a screen that may be old, and the worker answers with the present one.
        Assert.True(await server.Hub.Screens.ShowAsync(Session, worker, new() { ["type"] = "snapshot", ["screen"] = "$ ls -l" }, default));
        await ReadToAsync(slow, IsScreen);
        await ReadToAsync(quick, IsScreen);
        var asked = worker.Requests;
        var line = new string('.', 1 << 16);
        // The session prints no faster than the quick one reads, which is never as much behind as is dropped.
        using var room = new SemaphoreSlim(WaitingFrames<string>.MaxChars / line.Length / 2);
        var reading = ReadToAsync(quick, message =>
        {
            if (message == line) room.Release();
            return message == "the end";
        });
        var watch = Stopwatch.StartNew();
        for (var i = 0; i < 400; i++)
        {
            Assert.True(await room.WaitAsync(TimeSpan.FromSeconds(10)), $"the quick one waits for line {i}");
            await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output(line));
        }

        Shows(server, "$ the last");
        await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output("the end"));
        Assert.Equal(400, (await reading).Count(message => message == line));
        Assert.True(watch.Elapsed < TimeSpan.FromSeconds(30), watch.Elapsed.ToString());

        // It was not cut off, and has the end of it when it reads again.
        var late = await ReadToAsync(slow, IsScreen);
        Assert.InRange(late.Count, 1, 399);
        Assert.Contains("$ the last", late[^1], StringComparison.Ordinal);
        Assert.True(SpinWait.SpinUntil(() => worker.Requests == asked + 1, TimeSpan.FromSeconds(10)));
        Assert.Single(server.Hub.Registry.Get(Session)!.AwaitingScreen);
        Assert.Equal(2, server.Hub.Conn.BrowsersOf(Session).Count);
    }

    [Fact]
    public async Task One_that_reads_nothing_is_ended_when_it_has_to_go()
    {
        await using var server = await C100Server.StartAsync();
        server.Hub.Conn.RegisterWorker(Session, new RecordingWorker());
        Shows(server, "$ ls");
        var slow = await GreetedAsync(server, server.Token("share:demo:amy", "viewer"), smallWindow: true);
        var reading = ReadToAsync(await GreetedAsync(server, server.AdminToken), message => message == "the end");
        for (var i = 0; i < 200; i++) await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output(new string('.', 1 << 16)));
        await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output("the end"));
        await reading;
        Assert.Equal(2, server.Hub.Conn.BrowsersOf(Session).Count);

        using var http = server.Http(server.AdminToken);
        using var answer = await http.PostAsync($"/api/sessions/{Session}/viewers/revoke", null).WaitAsync(TimeSpan.FromSeconds(10));
        Assert.Equal(1, (await C100Server.ReadJsonAsync(answer)).GetProperty("closed").GetInt32());
        Assert.True(SpinWait.SpinUntil(() => server.Hub.Conn.BrowsersOf(Session).Count == 1, TimeSpan.FromSeconds(10)));
    }

    [Fact]
    public async Task One_that_goes_while_something_waits_for_it_is_put_away()
    {
        await using var server = await C100Server.StartAsync();
        server.Hub.Conn.RegisterWorker(Session, new RecordingWorker());
        Shows(server, "$ ls");
        var slow = await GreetedAsync(server, server.AdminToken, smallWindow: true);
        var reading = ReadToAsync(await GreetedAsync(server, server.AdminToken), message => message == "the end");
        for (var i = 0; i < 200; i++) await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output(new string('.', 1 << 16)));
        slow.Abort();
        Assert.True(SpinWait.SpinUntil(() => server.Hub.Conn.BrowsersOf(Session).Count == 1, TimeSpan.FromSeconds(10)));
        await server.Hub.Conn.BroadcastToBrowsersAsync(Session, Output("the end"));
        await reading;
    }

    [Fact]
    public async Task A_browser_that_says_nothing_for_too_long_is_let_go()
    {
        await using var server = await C100Server.StartAsync(new() { Hub = hub => hub.WsIdleTimeout = TimeSpan.FromMilliseconds(300) });
        var browser = await server.BrowserAsync(server.AdminToken);
        await ReadToAsync(browser, _ => false);
        Assert.Equal(WebSocketCloseStatus.NormalClosure, browser.CloseStatus);
    }

    [Fact]
    public async Task A_browser_for_which_too_much_is_held_while_it_is_greeted_is_closed()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            Deps = (config, hub) => C100Server.Default(config, hub, browserSetup: async () =>
            {
                for (var i = 0; i < 3; i++)
                {
                    await hub.Conn.BroadcastToBrowsersAsync(Session, new()
                    {
                        ["type"] = "http_req", ["_channel"] = "http", ["body_b64"] = new string('A', WaitingFrames<string>.MaxChars / 2),
                    });
                }
            }),
        });
        var browser = await server.BrowserAsync(server.AdminToken);
        await ReadToAsync(browser, _ => false);
        Assert.Equal(((WebSocketCloseStatus)1013, "reading too slowly"), (browser.CloseStatus, browser.CloseStatusDescription));
    }
}
