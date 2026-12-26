//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Client;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Tests.Vnc;

/// <summary>
/// The live relay of a graphical console, and the lease it is opened with: input ends with
/// the lease, whatever is still held down is let go of, and the picture stays.
/// </summary>
public sealed class HumanVncLeaseTests
{
    private static readonly byte[] Handshake = [.. "RFB 003.008\n"u8, 1, 1];
    private static readonly byte[] Ctrl = [4, 1, 0, 0, 0, 0, 0xFF, 0xE3];
    private static readonly byte[] CtrlUp = [4, 0, .. Ctrl[2..]];
    private static readonly byte[] Shift = [4, 1, 0, 0, 0, 0, 0xFF, 0xE1];
    private static readonly byte[] ShiftUp = [4, 0, .. Shift[2..]];
    private static readonly byte[] Click = [5, 1, 0, 9, 0, 9];
    private static readonly byte[] ClickEnd = [5, 0, .. Click[2..]];
    private static readonly byte[] Moved = [5, 1, 0, 20, 0, 30];
    private static readonly byte[] MovedEnd = [5, 0, .. Moved[2..]];
    private static readonly byte[] Paste = [6, 0, 0, 0, 0, 0, 0, 1, (byte)'x'];
    private static readonly byte[] Ask = [3, 1, 0, 0, 0, 0, 0, 0, 0, 0];

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    /// <summary>A console that a leaseholder drives: what it is sent, and how his lease ends.</summary>
    private sealed class LeasedConsole : IAsyncDisposable
    {
        private const string Worker = C100Server.Session;
        private readonly C100Server _server;
        private readonly HijackClient _client;
        private readonly string _lease;

        private LeasedConsole(C100Server server, HijackClient client, string lease)
        {
            (_server, _client, _lease) = (server, client, lease);
            _server.Server.HumanVncUpstreamFactory = _ => Task.FromResult<(Stream, IAsyncDisposable?)>((Upstream, null));
        }

        public ScriptedDuplexStream Upstream { get; } = new();

        public ClientWebSocket Viewer { get; } = new();

        /// <summary>What the console got after the handshake.</summary>
        public byte[] Got => Upstream.Written.Length > Handshake.Length ? Upstream.Written[Handshake.Length..] : [];

        public static async Task<LeasedConsole> OpenAsync(params byte[][] typed)
        {
            var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
            server.Hub.Conn.RegisterWorker(Worker, new Silent());
            var client = HijackClient.WithBearer(server.BaseUrl, server.AdminToken);
            var lease = (string)(await client.AcquireAsync(Worker, owner: "me", leaseS: 60))["hijack_id"]!;
            var console = new LeasedConsole(server, client, lease);
            console.Viewer.Options.SetRequestHeader("Authorization", "Bearer " + server.AdminToken);
            await console.Viewer.ConnectAsync(
                new Uri($"ws{server.BaseUrl[4..]}/worker/{Worker}/hijack/{lease}/gui/vnc"), CancellationToken.None);
            var start = typed.SelectMany(one => one).ToArray();
            await console.SendAsync(Handshake, start);
            await UntilAsync(() => console.Got.Length == start.Length);
            Assert.Equal(start, console.Got);
            return console;
        }

        public Task SendAsync(params byte[][] messages) => Viewer.SendAsync(
            messages.SelectMany(one => one).ToArray(), WebSocketMessageType.Binary, true, CancellationToken.None);

        public async Task EndAsync(string how)
        {
            switch (how)
            {
                case "expired":
                    _server.Hub.Registry.Get(Worker)!.HijackSession!.LeaseExpiresAt = _server.Hub.Clock.Monotonic();
                    break;
                case "gone with the worker":
                    Assert.True(_server.Hub.Registry.Discard(Worker));
                    break;
                default:
                    await _client.ReleaseAsync(Worker, _lease);
                    if (how == "taken over") await _client.AcquireAsync(Worker, owner: "another", leaseS: 60);
                    break;
            }
        }

        public async ValueTask DisposeAsync()
        {
            Viewer.Dispose();
            _client.Dispose();
            await _server.DisposeAsync();
        }
    }

    /// <summary>The socket is a second way to a console, and asks what attaching to one asks.</summary>
    [Theory]
    [InlineData("session.read session.control.hijack", false)]
    [InlineData("session.read session.control.hijack graphical.session.attach", true)]
    public async Task The_socket_is_for_whoever_may_attach_to_a_console(string scopes, bool allowed)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].AutoStart = false });
        server.Hub.Conn.RegisterWorker(C100Server.Session, new Silent());
        var opened = 0;
        using var upstream = new ScriptedDuplexStream();
        server.Server.HumanVncUpstreamFactory = _ =>
        {
            opened++;
            return Task.FromResult<(Stream, IAsyncDisposable?)>((upstream, null));
        };
        var token = server.TokenWith("admin", null, ["admin"], scopes);
        using var client = HijackClient.WithBearer(server.BaseUrl, token);
        var lease = (string)(await client.AcquireAsync(C100Server.Session, owner: "me", leaseS: 60))["hijack_id"]!;
        using var viewer = new ClientWebSocket();
        viewer.Options.SetRequestHeader("Authorization", "Bearer " + token);
        viewer.Options.CollectHttpResponseDetails = true;
        var refused = await Record.ExceptionAsync(() => viewer.ConnectAsync(
            new Uri($"ws{server.BaseUrl[4..]}/worker/{C100Server.Session}/hijack/{lease}/gui/vnc"), CancellationToken.None));

        Assert.Equal((allowed, allowed ? 1 : 0), (refused is null, opened));
        Assert.Equal(allowed ? HttpStatusCode.SwitchingProtocols : HttpStatusCode.Forbidden, viewer.HttpStatusCode);
    }

    private static async Task UntilAsync(Func<bool> done)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (!done()) await Task.Delay(5, limit.Token);
    }

    public static TheoryData<string, string> EndingsAndInputs()
    {
        var all = new TheoryData<string, string>();
        foreach (var how in new[] { "released", "expired", "taken over", "gone with the worker" })
        {
            foreach (var input in new[] { "key", "click", "paste" }) all.Add(how, input);
        }

        return all;
    }

    /// <summary>The lease was looked at when the socket was opened, and never again.</summary>
    [Theory]
    [MemberData(nameof(EndingsAndInputs))]
    public async Task Input_ends_with_the_lease_and_the_picture_stays(string how, string input)
    {
        byte[] typed = input switch
        {
            "key" => [.. Ctrl, .. CtrlUp],
            "click" => [.. Click, .. ClickEnd],
            _ => Paste,
        };
        await using var console = await LeasedConsole.OpenAsync(typed);
        await console.EndAsync(how);
        await console.SendAsync(typed, Ask);
        await UntilAsync(() => console.Got.AsSpan().EndsWith(Ask));
        Assert.Equal([.. typed, .. Ask], console.Got);

        console.Upstream.EnqueueRead("picture"u8.ToArray());
        var seen = new byte[64];
        var message = await console.Viewer.ReceiveAsync(seen, CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(20));
        Assert.Equal("picture", Encoding.ASCII.GetString(seen, 0, message.Count));
    }

    /// <summary>The next one who drives would drive with it. The holder's own release comes too late, and is dropped.</summary>
    [Theory]
    [InlineData("released")]
    [InlineData("expired")]
    [InlineData("taken over")]
    [InlineData("gone with the worker")]
    public async Task What_is_held_down_when_the_lease_ends_is_let_go(string how)
    {
        byte[] typed = [.. Ctrl, .. Shift, .. Ctrl, .. Click, .. Moved];
        await using var console = await LeasedConsole.OpenAsync(typed);
        await console.EndAsync(how);
        byte[] after = [.. typed, .. ShiftUp, .. CtrlUp, .. MovedEnd];
        await UntilAsync(() => console.Got.Length >= after.Length);
        await console.SendAsync(CtrlUp, MovedEnd, Ask);
        await UntilAsync(() => console.Got.AsSpan().EndsWith(Ask));
        Assert.Equal([.. after, .. Ask], console.Got);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task What_is_held_down_when_the_socket_ends_is_let_go(bool closes)
    {
        await using var console = await LeasedConsole.OpenAsync(Ctrl, Click);
        if (closes) await console.Viewer.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
        else console.Viewer.Abort();
        await UntilAsync(() => console.Got.AsSpan().EndsWith((byte[])[.. CtrlUp, .. ClickEnd]));
    }

    [Fact]
    public async Task What_was_let_go_is_not_let_go_again()
    {
        byte[] typed = [.. Ctrl, .. Click, .. CtrlUp, .. ClickEnd];
        await using var console = await LeasedConsole.OpenAsync(typed);
        await console.EndAsync("released");
        await console.Viewer.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(20));
        Assert.Equal(typed, console.Got);
    }

    [Fact]
    public async Task A_console_that_is_gone_needs_no_release()
    {
        await using var console = await LeasedConsole.OpenAsync(Ctrl);
        console.Upstream.WriteError = new IOException("gone");
        await console.EndAsync("released");
        await UntilAsync(() => console.Upstream.FailedWrites > 0);
        await console.Viewer.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(20));
        Assert.Equal(1, console.Upstream.FailedWrites);
    }

    /// <summary>The relay went on waiting for a picture that nobody looked at any more.</summary>
    [Fact]
    public async Task Closing_the_page_of_a_console_whose_picture_stands_still_ends_the_relay()
    {
        HumanRelay.DrainTimeout = Timeout.InfiniteTimeSpan; // only for the relay of this test
        using var page = new MemoryStream([.. Handshake, .. Ctrl]);
        using var seen = new MemoryStream();
        var console = new ScriptedDuplexStream();
        await HumanRelay.RelayAsync(
            page, console, console, seen, (_, _, _, _) => true, "s", "l", "p", "admin").WaitAsync(TimeSpan.FromSeconds(20));
        Assert.Equal([.. Handshake, .. Ctrl, .. CtrlUp], console.Written);
    }

    [Fact]
    public async Task Closing_the_page_closes_the_connection_to_the_console()
    {
        await using var console = await LeasedConsole.OpenAsync(Ctrl);
        await console.Viewer.CloseAsync(WebSocketCloseStatus.NormalClosure, "bye", CancellationToken.None)
            .WaitAsync(TimeSpan.FromSeconds(20));
        await UntilAsync(() => console.Upstream.Closed);
        Assert.Equal([.. Ctrl, .. CtrlUp], console.Got);
    }
}
