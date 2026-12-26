//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Colors;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Gateway;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Gateway;

/// <summary>A telnet client that outlives its connections to the server, and what it is shown.</summary>
public sealed class GatewaySessionTests
{
    /// <summary>One connection for a client that is asked nothing.</summary>
    internal static readonly GatewayOptions Once = new() { Negotiate = false, MaxReconnects = 0 };

    private const string Notice = "\u001b7\u001b[999;1H\u001b[2;36m* reconnecting...\u001b[0m\u001b8";
    private const string Start = "ws://scripted/ws";

    private static readonly TimeSpan Limit = TimeSpan.FromSeconds(10);

    private static readonly GatewayOptions Again = Once with { MaxReconnects = 2, ReconnectDelay = TimeSpan.Zero };

    private static string Frame(string type, string key, string value) =>
        ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = type, [key] = value });

    /// <summary>Have the session over these sockets, one per connection; null is a server that is not there.</summary>
    private static async Task<List<string>> RunAsync(Func<Task> session, params ScriptedWebSocket?[] sockets)
    {
        var urls = new List<string>();
        var saved = GatewayDrive.ConnectWebSocketAsync;
        GatewayDrive.ConnectWebSocketAsync = (uri, _) =>
        {
            urls.Add(uri.OriginalString);
            return sockets[urls.Count - 1] is { } ws ? Task.FromResult<WebSocket>(ws) : Task.FromException<WebSocket>(new WebSocketException("refused"));
        };
        try
        {
            await session().WaitAsync(Limit);
            return urls;
        }
        finally
        {
            GatewayDrive.ConnectWebSocketAsync = saved;
        }
    }

    private static ScriptedWebSocket Lost(string text)
    {
        var ws = new ScriptedWebSocket();
        ws.EnqueueText(text);
        ws.EnqueueError(new WebSocketException("reset"));
        return ws;
    }

    private static ScriptedWebSocket Closed(string text)
    {
        var ws = new ScriptedWebSocket();
        ws.EnqueueText(text);
        ws.EnqueueClose();
        return ws;
    }

    private static List<string> Sent(ScriptedWebSocket ws) => ws.Sent.Select(one => Encoding.UTF8.GetString(one.Data)).ToList();

    [Fact]
    public async Task A_lost_connection_is_replaced_and_the_session_claimed_again()
    {
        var first = Lost(Frame("session_token", "token", "t-1") + "one");
        var last = Closed(Frame("resume_ok", "token", "t-1") + "two");
        var local = new ScriptedDuplexStream();

        var urls = await RunAsync(() => GatewayDrive.RunAsync(local, Start, Again), first, null, last);

        Assert.Equal(3, urls.Count);
        Assert.Equal($"one{Notice}{Notice}\r\n[Session resumed]\r\ntwo", Encoding.Latin1.GetString(local.Written));
        Assert.Equal(new[] { Frame("resume", "token", "t-1"), ControlChannelCodec.EncodeControlFrame(GatewayPump.HelloFrame()) }, Sent(last));
    }

    [Fact]
    public async Task A_token_that_was_refused_is_not_shown_again()
    {
        var last = Closed("");
        await RunAsync(
            () => GatewayDrive.RunAsync(new ScriptedDuplexStream(), Start, Again),
            Lost(Frame("session_token", "token", "t-1") + Frame("resume_failed", "token", "t-1")), last);
        Assert.Equal(new[] { ControlChannelCodec.EncodeControlFrame(GatewayPump.HelloFrame()) }, Sent(last));
    }

    [Fact]
    public async Task A_client_is_let_go_after_as_many_connections_as_it_may_have() =>
        Assert.Equal(3, (await RunAsync(() => GatewayDrive.RunAsync(new ScriptedDuplexStream(), Start, Again), null, null, null)).Count);

    /// <summary>What it typed while no connection took it is for the next.</summary>
    [Fact]
    public async Task What_could_not_be_sent_is_sent_later()
    {
        var first = new ScriptedWebSocket { SendError = new WebSocketException("reset") };
        first.EnqueueError(new WebSocketException("reset"));
        var second = new ScriptedWebSocket();
        var local = new ScriptedDuplexStream();
        local.EnqueueRead("ls\n"u8.ToArray());

        var session = RunAsync(() => GatewayDrive.RunAsync(local, Start, Again), first, second);
        while (second.Sent.Count < 2) await Task.Delay(1);
        local.EnqueueEof();
        await session;

        Assert.Equal(ControlChannelCodec.EncodeTerminalData("ls\n"), Sent(second)[1]);
    }

    [Fact]
    public async Task Nobody_reconnects_for_a_client_that_has_gone()
    {
        var local = new ScriptedDuplexStream();
        var session = RunAsync(() => GatewayDrive.RunAsync(local, Start, Again with { ReconnectDelay = Timeout.InfiniteTimeSpan }), Lost("one"), null);
        await local.FirstWrite.WaitAsync(Limit);
        local.EnqueueEof();
        Assert.Single(await session);
    }

    [Fact]
    public async Task A_gateway_that_stops_lets_its_clients_go()
    {
        using var stopping = new CancellationTokenSource();
        var local = new ScriptedDuplexStream();
        var session = RunAsync(() => GatewayDrive.RunAsync(local, Start, Once, stopping.Token), Lost("one"), new());
        await local.FirstWrite.WaitAsync(Limit);
        await stopping.CancelAsync();
        await session;
    }

    /// <summary>The expected bytes are what the reference's codecs make of the text.</summary>
    [Theory]
    [InlineData(GatewayEncoding.Latin1, "\u00e9\u2580\n", new byte[] { 0xe9, (byte)'?', 13, 10 })]
    [InlineData(GatewayEncoding.Cp437, "\u00e9\u2580\u2550\U0001f600", new byte[] { 0x82, 0xdf, 0xcd, (byte)'?' })]
    [InlineData(GatewayEncoding.Utf8, "\u00e9\u2580", new byte[] { 0xc3, 0xa9, 0xe2, 0x96, 0x80 })]
    public async Task Text_becomes_the_bytes_that_the_terminal_reads(GatewayEncoding encoding, string text, byte[] shown)
    {
        var local = new ScriptedDuplexStream();
        await RunAsync(() => GatewayDrive.RunAsync(local, Start, Once with { Encoding = encoding }), Closed(text));
        Assert.Equal(shown, local.Written);
    }

    [Theory]
    [InlineData(ColorMode.Passthrough, "\x1b[38;2;255;0;0mx")]
    [InlineData(ColorMode.Mode256, "\x1b[38;5;196mx")]
    [InlineData(ColorMode.Mode16, "\x1b[31mx")]
    public async Task Colours_are_reduced_to_what_was_asked_for(ColorMode colors, string shown)
    {
        var local = new ScriptedDuplexStream();
        var ws = Closed("\x1b[38;2;255;0;0mx");
        await RunAsync(() => GatewayDrive.RunAsync(local, Start, Once with { Colors = colors }), ws);
        Assert.Equal(shown, Encoding.Latin1.GetString(local.Written));
    }

    [Theory]
    [InlineData("ws://h/t", ColorMode.Mode256, "ws://h/t?colormode=256")]
    [InlineData("ws://h/t?a=1", ColorMode.Passthrough, "ws://h/t?a=1&colormode=passthrough")]
    [InlineData("ws://h/t", ColorMode.Mode16, "ws://h/t?colormode=16")]
    [InlineData("ws://h/t", null, "ws://h/t")]
    public void The_server_is_told_the_colours_that_are_known(string url, ColorMode? colors, string asked) =>
        Assert.Equal(asked, GatewayDrive.WithColors(url, colors));

    /// <summary>A real client, which answers what it is asked and types at the same time.</summary>
    [Fact]
    public async Task A_client_is_asked_for_its_terminal_before_the_server_is_called()
    {
        await using var gateway = new TelnetGateway { OnAccept = (accepted, ct) => GatewayDrive.RunAsync(accepted, Start, Once with { Negotiate = true }, ct) };
        await gateway.StartAsync("127.0.0.1", 0);
        var ws = new ScriptedWebSocket();
        var urls = await RunAsync(
            async () =>
            {
                using var client = new TcpClient();
                await client.ConnectAsync(IPAddress.Loopback, gateway.Port);
                var stream = client.GetStream();
                var asked = new byte[6];
                await stream.ReadExactlyAsync(asked);
                Assert.Equal(IacNegotiator.Questions, asked);
                await stream.WriteAsync(Encoding.Latin1.GetBytes("early\u00ff\u00fb\u0018\u00ff\u00fb\u0027"));
                var more = new byte[12];
                await stream.ReadExactlyAsync(more);
                Assert.Equal(Encoding.Latin1.GetBytes("\u00ff\u00fa\u0018\u0001\u00ff\u00f0\u00ff\u00fa\u0027\u0001\u00ff\u00f0"), more);
                await stream.WriteAsync(Encoding.Latin1.GetBytes("\u00ff\u00fa\u0018\0XTERM-256COLOR\u00ff\u00f0\u00ff\u00fa\u0027\0\u00ff\u00f0"));
                while (ws.Sent.Count < 2) await Task.Delay(1);
                ws.EnqueueClose();
                Assert.Equal(0, await stream.ReadAsync(asked));
            },
            ws);
        Assert.Equal([Start + "?colormode=256"], urls);
        Assert.Equal(ControlChannelCodec.EncodeTerminalData("early"), Sent(ws)[1]);
    }

    /// <summary>One that says nothing about itself is served after a moment, and one that is not there is not.</summary>
    [Fact]
    public async Task A_client_that_does_not_answer_is_served_all_the_same()
    {
        var local = new ScriptedDuplexStream();
        Assert.Equal([Start], await RunAsync(() => GatewayDrive.RunAsync(local, Start, Once with { Negotiate = true }), Closed("hi")));
        Assert.EndsWith("hi", Encoding.Latin1.GetString(local.Written), StringComparison.Ordinal);

        var gone = new ScriptedDuplexStream { WriteError = new IOException("gone") };
        Assert.Empty(await RunAsync(() => GatewayDrive.RunAsync(gone, Start, new())));
    }

    [Fact]
    public async Task A_server_that_is_not_there_or_does_not_answer_is_one_that_is_lost()
    {
        using var silent = new TcpListener(IPAddress.Loopback, 0);
        silent.Start();
        var url = $"ws://127.0.0.1:{((IPEndPoint)silent.LocalEndpoint).Port}/ws";
        using var stopping = new CancellationTokenSource(TimeSpan.FromMilliseconds(200));
        await GatewayDrive.RunAsync(new ScriptedDuplexStream(), url, Once, stopping.Token).WaitAsync(Limit);
        silent.Stop();
        await GatewayDrive.RunAsync(new ScriptedDuplexStream(), url, Once).WaitAsync(Limit);
    }
}
