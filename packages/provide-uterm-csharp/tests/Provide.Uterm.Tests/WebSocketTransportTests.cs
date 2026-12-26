//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests;

/// <summary>What the WebSocket transport does with a peer that takes its time, says too much, or is not there.</summary>
public sealed class WebSocketTransportTests
{
    private static readonly TimeSpan Wait = TimeSpan.FromSeconds(10);

    private static ConnectOptions To(string url, IReadOnlyList<IPAddress>? addresses = null, Dictionary<string, string>? headers = null) =>
        new() { Ws = new WsOptions { Url = url, Headers = headers ?? [] }, Addresses = addresses };

    private static Task SayAsync(WebSocket socket, string text, WebSocketMessageType type = WebSocketMessageType.Text, bool isWhole = true) =>
        socket.SendAsync(Encoding.UTF8.GetBytes(text), type, isWhole, default);

    private static async Task HearAllAsync(WebSocket socket)
    {
        try
        {
            while ((await socket.ReceiveAsync(new byte[1024], default)).MessageType != WebSocketMessageType.Close)
            {
            }
        }
        catch (WebSocketException)
        {
            // Gone without a goodbye.
        }
    }

    /// <summary>Whoever waited in vain, or gave up, finds the connection as it was, and what comes later whole.</summary>
    [Fact]
    public async Task A_peer_that_says_nothing_for_a_while_is_still_there()
    {
        var speak = new TaskCompletionSource();
        await using var server = await LoopbackWsServer.StartAsync(async (socket, _) =>
        {
            await SayAsync(socket, "half a ", isWhole: false);
            await speak.Task;
            await SayAsync(socket, "word");
            var heard = new byte[16];
            var typed = await socket.ReceiveAsync(heard, default);
            await SayAsync(socket, Encoding.UTF8.GetString(heard, 0, typed.Count).ToUpperInvariant());
            await HearAllAsync(socket);
        });
        await using var transport = new WebSocketTransport();
        await transport.ConnectAsync("", 0, To(server.Url));

        for (var i = 0; i < 3; i++) Assert.Empty(await transport.ReceiveAsync(16, TimeSpan.FromMilliseconds(20)));
        using (var impatient = new CancellationTokenSource(20))
        {
            await Assert.ThrowsAnyAsync<OperationCanceledException>(() => transport.ReceiveAsync(16, Wait, impatient.Token));
        }

        Assert.True(transport.IsConnected());
        speak.SetResult();
        Assert.Equal("half a word", Encoding.UTF8.GetString(await transport.ReceiveAsync(16, Wait)));
        await transport.SendAsync("more"u8.ToArray());
        Assert.Equal("MORE", Encoding.UTF8.GetString(await transport.ReceiveAsync(16, Wait)));
    }

    [Fact]
    public async Task A_message_says_whether_it_is_text()
    {
        await using var server = await LoopbackWsServer.StartAsync(async (socket, _) =>
        {
            await SayAsync(socket, "text");
            await SayAsync(socket, "bytes", WebSocketMessageType.Binary);
            await HearAllAsync(socket);
        });
        await using var transport = new WebSocketTransport();
        await transport.ConnectAsync("", 0, To(server.Url));
        Assert.True((await transport.ReceiveMessageAsync(Wait, default))!.IsText);
        Assert.False((await transport.ReceiveMessageAsync(Wait, default))!.IsText);
    }

    /// <summary>The rest of a message that is too long is not taken for the next one; the peer is told and it is over.</summary>
    [Fact]
    public async Task A_message_that_is_too_long_ends_the_connection()
    {
        var told = new TaskCompletionSource<WebSocketCloseStatus?>();
        await using var server = await LoopbackWsServer.StartAsync(async (socket, _) =>
        {
            await SayAsync(socket, "far too long");
            told.SetResult((await socket.ReceiveAsync(new byte[16], default)).CloseStatus);
        });
        await using var transport = new WebSocketTransport { MaxMessageBytes = 4 };
        await transport.ConnectAsync("", 0, To(server.Url));

        var refused = await Assert.ThrowsAnyAsync<InvalidOperationException>(() => transport.ReceiveAsync(16, Wait));

        Assert.Equal("WebSocket reassembled message exceeds max 4", refused.Message);
        Assert.Equal(WebSocketCloseStatus.MessageTooBig, await told.Task.WaitAsync(Wait));
        Assert.False(transport.IsConnected());
        await Assert.ThrowsAsync<InvalidOperationException>(() => transport.SendAsync("x"u8.ToArray()));
    }

    /// <summary>A name that was judged is not looked up again, and the server is asked for by that name.</summary>
    [Fact]
    public async Task Only_the_judged_addresses_are_dialled()
    {
        var asked = "";
        await using var server = await LoopbackWsServer.StartAsync(async (socket, http) =>
        {
            asked = http.Request.Host.Value;
            await SayAsync(socket, "here");
            await HearAllAsync(socket);
        });
        var url = $"ws://nowhere.invalid:{server.Port}/ws";
        await using var transport = new WebSocketTransport();
        await transport.ConnectAsync("", 0, To(url, [IPAddress.Loopback]));
        Assert.Equal("here", Encoding.UTF8.GetString(await transport.ReceiveAsync(16, Wait)));
        Assert.Equal($"nowhere.invalid:{server.Port}", asked);
        Assert.True(IPAddress.IsLoopback(transport.Peer!));

        await using var refused = new WebSocketTransport();
        await Assert.ThrowsAsync<WebSocketException>(() => refused.ConnectAsync("", 0, To($"ws://nowhere.invalid:{FreePort()}/", [IPAddress.Loopback])));
        Assert.Null(refused.Peer);
    }

    private static int FreePort()
    {
        using var probe = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
        probe.Start();
        return ((IPEndPoint)probe.LocalEndpoint).Port;
    }

    /// <summary>A name and a password in the URL sign in, unless the caller says how to.</summary>
    [Theory]
    [InlineData("ada:open%20sesame@", null, "Basic YWRhOm9wZW4gc2VzYW1l")] // pragma: allowlist secret
    [InlineData("ada:p@ss@", null, "Basic YWRhOnBAc3M=")] // pragma: allowlist secret
    [InlineData("ada:word@", "Bearer other", "Bearer other")] // pragma: allowlist secret
    [InlineData("", null, "")]
    public async Task A_url_that_holds_a_password_signs_in_with_it(string holder, string? own, string expected)
    {
        var signedIn = new TaskCompletionSource<string>();
        await using var server = await LoopbackWsServer.StartAsync(async (socket, http) =>
        {
            signedIn.SetResult(http.Request.Headers.Authorization.ToString());
            await HearAllAsync(socket);
        });
        await using var transport = new WebSocketTransport();
        var headers = own is null ? [] : new Dictionary<string, string> { ["authorization"] = own };
        await transport.ConnectAsync("", 0, To($"ws://{holder}127.0.0.1:{server.Port}/ws?a=b#", headers: headers));
        Assert.Equal(expected, await signedIn.Task.WaitAsync(Wait));
    }

    [Theory]
    [InlineData("ws://token@127.0.0.1:1/", "the URL has a user name and no password", "ws://127.0.0.1:1/")]
    [InlineData("ws://127.0.0.1:1/#part", "a WebSocket URL has no fragment", "ws://127.0.0.1:1/")]
    public async Task A_url_that_says_what_no_server_is_told_is_refused(string url, string why, string shown)
    {
        await using var transport = new WebSocketTransport();
        var refused = await Assert.ThrowsAsync<WebSocketException>(() => transport.ConnectAsync("", 0, To(url)));
        Assert.Equal(($"Failed to connect to {shown}", why), (refused.Message, refused.InnerException!.Message));
    }
}
