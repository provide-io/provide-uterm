//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Transports;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Worker;

public sealed partial class PersistentWorker
{
    private static byte[] Frame(Dictionary<string, object?> message) =>
        Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(message));

    private byte[] Snapshot(object? requestId)
    {
        var screen = _terminal.GetSnapshot();
        var message = new Dictionary<string, object?>
        {
            ["type"] = "snapshot", ["screen"] = screen.Screen,
            ["cursor"] = new Dictionary<string, int> { ["x"] = screen.Cursor.X, ["y"] = screen.Cursor.Y },
            ["cols"] = screen.Cols, ["rows"] = screen.Rows, ["screen_hash"] = screen.ScreenHash,
            ["cursor_at_end"] = screen.CursorAtEnd, ["has_trailing_space"] = screen.HasTrailingSpace,
            ["ts"] = Shell.ShellFrames.NowTs(),
        };
        if (requestId is not null) message["req_id"] = requestId;
        return Frame(message);
    }

    private async Task ConnectAsync(SpawnedTerminal program, string endpoint, CancellationToken ct)
    {
        var wait = 1;
        while (!ct.IsCancellationRequested)
        {
            try
            {
                await using var link = await TermBridge.OpenAsync(
                    endpoint, _token, WebSocketTransport.DefaultMaxMessageBytes, ct).ConfigureAwait(false);
                wait = 1;
                await ForwardAsync(link, program, ct).ConfigureAwait(false);
            }
            catch (Exception error) when (error is WebSocketException or IOException or OperationCanceledException
                or InvalidOperationException or ControlChannel.ProtocolException)
            {
                // A hub outage never owns the foreground program's lifetime.
            }
            await Task.Delay(TimeSpan.FromSeconds(wait), ct).ConfigureAwait(false);
            wait = Math.Min(wait * 2, 30);
        }
    }

    private async Task ForwardAsync(WebSocketTransport link, SpawnedTerminal program, CancellationToken ct)
    {
        using var end = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var feed = new Feed(end);
        lock (_sync)
        {
            feed.Send(Frame(new() { ["type"] = "worker_hello", ["input_mode"] = "hijack" }));
            feed.Send(Snapshot(null));
            _remote = feed;
        }

        async Task ReadAsync()
        {
            var decoder = new ControlFrameDecoder();
            while (await link.ReceiveMessageAsync(Timeout.InfiniteTimeSpan, end.Token).ConfigureAwait(false) is { } message)
            {
                foreach (var chunk in decoder.FeedBytes(message.Data))
                {
                    if (chunk is DataChunk data)
                        await TypeAsync(program, Encoding.UTF8.GetBytes(data.Data), end.Token).ConfigureAwait(false);
                    else if (chunk is ControlChunk control && control.Control.GetValueOrDefault("type") is "snapshot_req")
                    {
                        lock (_sync) feed.Send(Snapshot(control.Control.GetValueOrDefault("req_id")));
                    }
                    else if (chunk is ControlChunk size && size.Control.GetValueOrDefault("type") is "resize"
                        && size.Control.GetValueOrDefault("cols") is long cols and >= 1 and <= 512
                        && size.Control.GetValueOrDefault("rows") is long rows and >= 1 and <= 256)
                    {
                        lock (_sync)
                        {
                            program.Resize((int)cols, (int)rows);
                            _terminal.Resize((int)cols, (int)rows);
                        }
                    }
                }
            }
        }

        try
        {
            var sending = feed.WriteAsync(bytes => link.SendAsync(bytes, end.Token));
            await ExchangeAsync(ReadAsync(), sending, end).ConfigureAwait(false);
        }
        finally { lock (_sync) _remote = null; }
    }
}
