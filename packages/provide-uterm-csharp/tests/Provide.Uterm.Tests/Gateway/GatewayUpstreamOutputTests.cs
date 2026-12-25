//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Gateway;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Gateway;

/// <summary>
/// What the gateway pump writes to the client for each upstream message, over
/// an in-memory WebSocket.
/// </summary>
public sealed class GatewayUpstreamOutputTests
{
    private static async Task<string> RunAsync(Action<ScriptedWebSocket> script, Func<Stream, Task> drive)
    {
        var ws = new ScriptedWebSocket();
        script(ws);
        ws.EnqueueClose();
        var local = new ScriptedDuplexStream();
        var saved = GatewayDrive.ConnectWebSocketAsync;
        GatewayDrive.ConnectWebSocketAsync = (_, _) => Task.FromResult<WebSocket>(ws);
        try
        {
            await drive(local).WaitAsync(TimeSpan.FromSeconds(10));
        }
        finally
        {
            GatewayDrive.ConnectWebSocketAsync = saved;
        }

        return Encoding.Latin1.GetString(local.Written);
    }

    private static Task<string> TelnetAsync(Action<ScriptedWebSocket> script) =>
        RunAsync(script, local => GatewayDrive.RunAsync(local, "ws://scripted/ws"));

    private static Task<string> SshAsync(Action<ScriptedWebSocket> script) =>
        RunAsync(script, local => GatewayDrive.RunSshAsync(local, "ws://scripted/ws", null));

    /// <summary>One message as one WebSocket fragment per byte.</summary>
    private static void EnqueueBytewise(ScriptedWebSocket ws, WebSocketMessageType type, byte[] data)
    {
        for (var i = 0; i < data.Length; i++)
        {
            ws.Enqueue(type, [data[i]], endOfMessage: i == data.Length - 1);
        }
    }

    [Fact]
    public async Task A_character_split_between_fragments_arrives_whole() =>
        Assert.Equal("na\u00efve \u00ff!", await TelnetAsync(ws =>
            EnqueueBytewise(ws, WebSocketMessageType.Text, Encoding.UTF8.GetBytes("na\u00efve \u00ff!"))));

    [Fact]
    public async Task A_control_frame_split_between_fragments_is_still_intercepted() =>
        Assert.Equal("x", await TelnetAsync(ws =>
            EnqueueBytewise(ws, WebSocketMessageType.Text, Encoding.UTF8.GetBytes(
                ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "hello" }) + "x"))));

    // Newlines are normalized per message, so a CRLF split inside one stays one.
    [Fact]
    public async Task A_newline_split_between_fragments_is_normalized_once() =>
        Assert.Equal("a\r\nb\r\n", await TelnetAsync(ws =>
            EnqueueBytewise(ws, WebSocketMessageType.Binary, "a\r\nb\n"u8.ToArray())));

    // SSH clients put their own terminal in raw mode, so output is not touched.
    [Fact]
    public async Task Ssh_output_is_passed_on_unchanged() =>
        Assert.Equal("a\nb\x7f\r\nc\n", await SshAsync(ws =>
        {
            ws.EnqueueText("a\nb\x7f");
            ws.Enqueue(WebSocketMessageType.Binary, "\r\nc\n"u8.ToArray());
        }));

    // The message limit is the reference client's: past it the session ends.
    [Fact]
    public async Task A_message_past_the_size_limit_ends_the_session() =>
        Assert.Equal("ok", await TelnetAsync(ws =>
        {
            ws.EnqueueText("ok");
            var half = new byte[(GatewayDrive.MaxUpstreamMessageBytes / 2) + 1];
            foreach (var chunk in half.Chunk(4096))
            {
                ws.Enqueue(WebSocketMessageType.Binary, chunk, endOfMessage: false);
            }

            foreach (var chunk in half.Chunk(4096))
            {
                ws.Enqueue(WebSocketMessageType.Binary, chunk, endOfMessage: false);
            }

            ws.Enqueue(WebSocketMessageType.Binary, [1]);
            ws.EnqueueText("never");
        }));
}
