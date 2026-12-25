//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Server;

namespace Provide.Uterm.Gateway;

/// <summary>
/// Bidirectional pump: local stream (TCP/SSH channel) ↔ remote terminal WebSocket.
/// Port of packages/provide-uterm-go/gateway pumpOnce / drive (core path).
/// </summary>
public static class GatewayDrive
{
    /// <summary>
    /// The longest upstream message accepted: the default of the reference's
    /// WebSocket client. A longer one ends the session.
    /// </summary>
    internal const int MaxUpstreamMessageBytes = 1 << 20;

    /// <summary>The most redirects followed in one session.</summary>
    private const int MaxRedirects = 5;

    /// <summary>How long a closed upstream has to say goodbye: the reference client's default.</summary>
    private static readonly TimeSpan CloseTimeout = TimeSpan.FromSeconds(10);

    private static readonly Provide.Telemetry.Logger Log =
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.gateway");

    /// <summary>
    /// Run one session for an accepted TCP client against <paramref name="wsUrl"/>.
    /// </summary>
    public static async Task RunAsync(
        TcpClient client,
        string wsUrl,
        CancellationToken cancellationToken = default)
    {
        using var _ = client;
        await using var network = client.GetStream();
        await RunAsync(network, wsUrl, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// Run one telnet session for a local duplex stream against <paramref name="wsUrl"/>.
    /// </summary>
    public static Task RunAsync(
        Stream local,
        string wsUrl,
        CancellationToken cancellationToken = default) =>
        PumpAsync(local, wsUrl, identityFrame: null, TelnetWriteTransform, cancellationToken);

    /// <summary>
    /// Run one SSH session against <paramref name="wsUrl"/>. An identity frame, when
    /// there is one, is the first message sent. Output reaches the client unchanged:
    /// an SSH client's terminal is in raw mode.
    /// </summary>
    public static Task RunSshAsync(
        Stream local,
        string wsUrl,
        IReadOnlyDictionary<string, object?>? identityFrame,
        CancellationToken cancellationToken = default) =>
        PumpAsync(local, wsUrl, identityFrame, static raw => raw, cancellationToken);

    /// <summary>
    /// Pumps one client against <paramref name="wsUrl"/>, and against every address of
    /// the same server that a <c>redirect</c> frame then sends it to.
    /// </summary>
    private static async Task PumpAsync(
        Stream local,
        string wsUrl,
        IReadOnlyDictionary<string, object?>? identityFrame,
        Func<byte[], byte[]> toClient,
        CancellationToken cancellationToken)
    {
        var st = new GatewayPump.ControlState();
        for (var redirects = 0; ; redirects++)
        {
            await PumpOnceAsync(local, wsUrl, st, identityFrame, toClient, cancellationToken).ConfigureAwait(false);
            if (st.Redirect is not { } path)
            {
                return;
            }

            var next = GatewayPump.ApplyRedirect(wsUrl, path);
            if (next is null || redirects == MaxRedirects)
            {
                Log.Warn(
                    next is null ? "gateway_redirect_rejected" : "gateway_redirect_cap_exceeded",
                    new Dictionary<string, object?> { ["target"] = path });
                return;
            }

            wsUrl = next;
            st.Redirect = null;
        }
    }

    private static async Task PumpOnceAsync(
        Stream local,
        string wsUrl,
        GatewayPump.ControlState st,
        IReadOnlyDictionary<string, object?>? identityFrame,
        Func<byte[], byte[]> toClient,
        CancellationToken cancellationToken)
    {
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        using var ws = await ConnectWebSocketAsync(new Uri(wsUrl), cts.Token).ConfigureAwait(false);

        var resume = st.Token is { } held ? GatewayPump.ResumeFrame(held) : null;
        foreach (var frame in new[] { identityFrame, resume, GatewayPump.HelloFrame() })
        {
            if (frame is not null)
            {
                await ws.SendAsync(
                    Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(frame)),
                    WebSocketMessageType.Text,
                    true,
                    cts.Token).ConfigureAwait(false);
            }
        }

        var decoder = new ControlFrameDecoder();
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(cts.Token);
        var token = linked.Token;

        var localToWs = Task.Run(async () =>
        {
            var buf = new byte[4096];
            try
            {
                while (!token.IsCancellationRequested && ws.State == WebSocketState.Open)
                {
                    var n = await local.ReadAsync(buf.AsMemory(0, buf.Length), token)
                        .ConfigureAwait(false);
                    if (n <= 0)
                    {
                        break;
                    }

                    var channel = WsBytes.WsBytesToChannelStr(buf.AsSpan(0, n));
                    var encoded = ControlChannelCodec.EncodeTerminalData(channel);
                    await ws.SendAsync(
                        Encoding.UTF8.GetBytes(encoded),
                        WebSocketMessageType.Text,
                        true,
                        token).ConfigureAwait(false);
                }
            }
            catch
            {
                // peer closed
            }
            finally
            {
                linked.Cancel();
            }
        }, CancellationToken.None);

        var wsToLocal = Task.Run(async () =>
        {
            try
            {
                while (!token.IsCancellationRequested && ws.State == WebSocketState.Open)
                {
                    var message = await WebSocketMessageReader.ReadAsync(ws, MaxUpstreamMessageBytes, token)
                        .ConfigureAwait(false);
                    if (message.MessageType == WebSocketMessageType.Close)
                    {
                        break;
                    }

                    if (message.MessageType == WebSocketMessageType.Binary)
                    {
                        await WriteAsync(message.Payload).ConfigureAwait(false);
                        continue;
                    }

                    IReadOnlyList<Chunk> events;
                    try
                    {
                        events = decoder.Feed(Encoding.UTF8.GetString(message.Payload));
                    }
                    catch (ProtocolException)
                    {
                        continue; // not a frame the client should see
                    }

                    foreach (var ev in events)
                    {
                        switch (ev)
                        {
                            case ControlChunk ctrl:
                                byte[] notice = [];
                                GatewayPump.HandleControlFrame(ctrl.Control, st, text => notice = text);
                                if (notice.Length > 0)
                                {
                                    await WriteAsync(notice).ConfigureAwait(false);
                                }

                                if (st.Redirect is not null)
                                {
                                    return;
                                }

                                break;
                            case DataChunk data:
                                await WriteAsync(WsBytes.ChannelStrToBytes(data.Data)).ConfigureAwait(false);
                                break;
                        }
                    }
                }
            }
            catch
            {
                // peer closed
            }
            finally
            {
                linked.Cancel();
            }
        }, CancellationToken.None);

        async Task WriteAsync(byte[] raw)
        {
            await local.WriteAsync(toClient(raw), token).ConfigureAwait(false);
            await local.FlushAsync(token).ConfigureAwait(false);
        }

        await Task.WhenAny(localToWs, wsToLocal).ConfigureAwait(false);
        linked.Cancel();
        // Both pumps swallow their own faults, so this only waits for the
        // other direction to observe the cancel: the session is over when
        // RunAsync returns, not some time after.
        await Task.WhenAll(localToWs, wsToLocal).ConfigureAwait(false);
        try
        {
            if (ws.State == WebSocketState.Open)
            {
                using var closing = new CancellationTokenSource(CloseTimeout);
                await ws.CloseAsync(WebSocketCloseStatus.NormalClosure, "bye", closing.Token)
                    .ConfigureAwait(false);
            }
        }
        catch
        {
            // ignore
        }
    }

    /// <summary>
    /// Opens the upstream WebSocket. A test seam (defaulting to a real
    /// <see cref="ClientWebSocket"/>) so the pumps can run against an
    /// in-memory socket whose every failure is scriptable.
    /// </summary>
    internal static Func<Uri, CancellationToken, Task<WebSocket>> ConnectWebSocketAsync { get; set; } =
        DefaultConnectWebSocketAsync;

    private static async Task<WebSocket> DefaultConnectWebSocketAsync(Uri uri, CancellationToken ct)
    {
        var ws = new ClientWebSocket();
        try
        {
            await ws.ConnectAsync(uri, ct).ConfigureAwait(false);
            return ws;
        }
        catch
        {
            ws.Dispose();
            throw;
        }
    }

    /// <summary>
    /// Newlines become CRLF for a telnet client. Every other byte passes, DEL
    /// included: it is legal in server art and terminals ignore it, where a BS in
    /// its place would move the cursor.
    /// </summary>
    internal static byte[] TelnetWriteTransform(byte[] raw)
    {
        var s = Encoding.Latin1.GetString(raw);
        s = s.Replace("\r\n", "\n", StringComparison.Ordinal);
        s = s.Replace("\n", "\r\n", StringComparison.Ordinal);
        return Encoding.Latin1.GetBytes(s);
    }
}
