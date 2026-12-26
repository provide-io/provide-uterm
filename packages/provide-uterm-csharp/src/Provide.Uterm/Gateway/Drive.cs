//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Colors;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Defaults;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;

namespace Provide.Uterm.Gateway;

/// <summary>What the text of a server becomes for a telnet client, whose terminal reads bytes.</summary>
public enum GatewayEncoding
{
    /// <summary>The server took each byte of a terminal for a character, and they become bytes again.</summary>
    Latin1,
    Cp437,
    Utf8,
}

/// <summary>How a telnet client is served.</summary>
public sealed record GatewayOptions
{
    /// <summary>The colours that what is shown is reduced to.</summary>
    public ColorMode Colors { get; init; } = ColorMode.Passthrough;

    public GatewayEncoding Encoding { get; init; } = GatewayEncoding.Latin1;

    /// <summary>Whether the client is asked which terminal it has, for the server to know its colours.</summary>
    public bool Negotiate { get; init; } = true;

    /// <summary>Connections in a row that are lost before the client is let go.</summary>
    public int MaxReconnects { get; init; } = 12;

    public TimeSpan ReconnectDelay { get; init; } = TimeSpan.FromSeconds(3);
}

/// <summary>
/// The session of one telnet client on a terminal that a server has behind a WebSocket. Port of
/// <c>_run_gateway_session</c> and its pumps: a connection that is lost is replaced and the
/// session claimed again, one that the server has closed on purpose is not.
/// </summary>
public static class GatewayDrive
{
    /// <summary>
    /// The longest upstream message accepted: the default of the reference's
    /// WebSocket client. A longer one ends the connection.
    /// </summary>
    internal const int MaxUpstreamMessageBytes = 1 << 20;

    /// <summary>The most redirects followed in one session.</summary>
    private const int MaxRedirects = 5;

    /// <summary>How long the server has to say goodbye.</summary>
    private static readonly TimeSpan ToSayGoodbye = TimeSpan.FromSeconds(1);

    /// <summary>In dim cyan at the bottom of the screen, with the cursor put back.</summary>
    private static readonly byte[] Reconnecting = "\u001b7\u001b[999;1H\u001b[2;36m* reconnecting...\u001b[0m\u001b8"u8.ToArray();

    private static readonly Provide.Telemetry.Logger Log =
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.gateway");

    /// <summary>How the connection to a server has ended.</summary>
    private enum End
    {
        /// <summary>The client has gone, or the server has closed it on purpose.</summary>
        ForGood,
        Lost,
        Redirected,
    }

    /// <summary>Serve an accepted client until one of the two has had enough.</summary>
    public static async Task RunAsync(TcpClient client, string wsUrl, GatewayOptions options, CancellationToken cancellationToken = default)
    {
        using var _ = client;
        // Keystrokes must not wait for more.
        client.NoDelay = true;
        await using var network = client.GetStream();
        await RunAsync(network, wsUrl, options, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>Serve the client on the other end of <paramref name="local"/>.</summary>
    public static async Task RunAsync(Stream local, string wsUrl, GatewayOptions options, CancellationToken cancellationToken = default)
    {
        using var client = new GatewayClient(local, options.Negotiate);
        try
        {
            await client.StartAsync(cancellationToken).ConfigureAwait(false);
            await ServeAsync(client, wsUrl, options, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception error) when (GatewayClient.IsGone(error))
        {
            // The client has gone, or this program is leaving.
        }
    }

    private static async Task ServeAsync(GatewayClient client, string wsUrl, GatewayOptions options, CancellationToken ct)
    {
        var state = new GatewayPump.ControlState();
        for (var (lost, redirects) = (0, 0); lost <= options.MaxReconnects;)
        {
            var end = await ConverseAsync(client, WithColors(wsUrl, client.Negotiator.Colors), state, options, ct).ConfigureAwait(false);
            if (end == End.ForGood || client.Gone.IsCompleted) return;
            if (end == End.Redirected)
            {
                var next = GatewayPump.ApplyRedirect(wsUrl, state.Redirect!);
                if (next is null || ++redirects > MaxRedirects)
                {
                    Log.Warn(
                        next is null ? "gateway_redirect_rejected" : "gateway_redirect_cap_exceeded",
                        new Dictionary<string, object?> { ["target"] = state.Redirect });
                    return;
                }

                (wsUrl, state.Redirect, lost) = (next, null, 0);
                continue;
            }

            if (++lost > options.MaxReconnects) return;
            await client.WriteAsync(Reconnecting, ct).ConfigureAwait(false);
            await Task.WhenAny(client.Gone, Task.Delay(options.ReconnectDelay, ct)).ConfigureAwait(false);
            if (client.Gone.IsCompleted) return;
            ct.ThrowIfCancellationRequested();
        }
    }

    /// <summary>The address that tells the server what the client's terminal can show.</summary>
    internal static string WithColors(string wsUrl, ColorMode? colors) => colors is { } known
        ? $"{wsUrl}{(wsUrl.Contains('?', StringComparison.Ordinal) ? '&' : '?')}colormode={ColorModes.NameOf(known)}"
        : wsUrl;

    /// <summary>Have the session on one connection, until that is over.</summary>
    private static async Task<End> ConverseAsync(
        GatewayClient client, string wsUrl, GatewayPump.ControlState state, GatewayOptions options, CancellationToken ct)
    {
        using var over = CancellationTokenSource.CreateLinkedTokenSource(ct);
        WebSocket ws;
        try
        {
            ws = await ConnectWebSocketAsync(new Uri(wsUrl), ct).ConfigureAwait(false);
        }
        catch (Exception error) when (error is WebSocketException or HttpRequestException)
        {
            return End.Lost;
        }

        using var _ = ws;
        // Their errors are how a connection is lost, and each ends for the other, too.
        var sending = SendTypedAsync(client, ws, state, over.Token);
        var showing = ShowSentAsync(client, ws, state, options, over.Token);
        var first = await Task.WhenAny(sending, showing).ConfigureAwait(false);
        var end = await EndOfAsync(first).ConfigureAwait(false);
        if (first == sending && end == End.Lost)
        {
            // What the server said last is still shown, and that may be its goodbye.
            await Task.WhenAny(showing, Task.Delay(ToSayGoodbye, ct)).ConfigureAwait(false);
            if (showing.IsCompleted) end = await EndOfAsync(showing).ConfigureAwait(false);
        }

        await SayGoodbyeAsync(ws, showing).ConfigureAwait(false);
        await over.CancelAsync().ConfigureAwait(false);
        await Task.WhenAll(EndOfAsync(sending), EndOfAsync(showing)).ConfigureAwait(false);
        return end;
    }

    private static async Task<End> EndOfAsync(Task<End> pump)
    {
        try
        {
            return await pump.ConfigureAwait(false);
        }
        catch (Exception error) when (error is WebSocketException or WebSocketMessageException or InvalidOperationException || GatewayClient.IsGone(error))
        {
            return End.Lost;
        }
    }

    /// <summary>Close the connection as it should be, if the server is still there for it.</summary>
    private static async Task SayGoodbyeAsync(WebSocket ws, Task showing)
    {
        if (ws.State is not (WebSocketState.Open or WebSocketState.CloseReceived)) return;
        using var limit = new CancellationTokenSource(ToSayGoodbye);
        try
        {
            await ws.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "bye", limit.Token).ConfigureAwait(false);
            // Its own goodbye is read by whoever still reads.
            await showing.WaitAsync(limit.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is WebSocketException or WebSocketMessageException or InvalidOperationException || GatewayClient.IsGone(error))
        {
            // Not there any more.
        }
    }

    /// <summary>Send what the client types. What could not be sent is left for the next connection.</summary>
    private static async Task<End> SendTypedAsync(GatewayClient client, WebSocket ws, GatewayPump.ControlState state, CancellationToken ct)
    {
        Task Send(string text) => ws.SendAsync(Encoding.UTF8.GetBytes(text), WebSocketMessageType.Text, true, ct);
        if (state.Token is { } held) await Send(ControlChannelCodec.EncodeControlFrame(GatewayPump.ResumeFrame(held))).ConfigureAwait(false);
        await Send(ControlChannelCodec.EncodeControlFrame(GatewayPump.HelloFrame())).ConfigureAwait(false);
        while (await client.Typed.WaitToReadAsync(ct).ConfigureAwait(false))
        {
            while (client.Typed.TryPeek(out var typed))
            {
                await Send(ControlChannelCodec.EncodeTerminalData(WsBytes.WsBytesToChannelStr(typed))).ConfigureAwait(false);
                client.Typed.TryRead(out _);
            }
        }

        return End.ForGood;
    }

    /// <summary>Show the client what the server sends.</summary>
    private static async Task<End> ShowSentAsync(
        GatewayClient client, WebSocket ws, GatewayPump.ControlState state, GatewayOptions options, CancellationToken ct)
    {
        var decoder = new ControlFrameDecoder();
        while (true)
        {
            var message = await WebSocketMessageReader.ReadAsync(ws, MaxUpstreamMessageBytes, ct).ConfigureAwait(false);
            if (message.MessageType == WebSocketMessageType.Close) return message.CloseStatus == WebSocketCloseStatus.NormalClosure ? End.ForGood : End.Lost;
            var shown = new List<byte>();
            if (message.MessageType == WebSocketMessageType.Binary)
            {
                shown.AddRange(ForTelnet(message.Payload, options.Colors));
            }
            else
            {
                foreach (var one in Read(decoder, message.Payload))
                {
                    if (one is DataChunk data) shown.AddRange(ForTelnet(Encode(data.Data, options.Encoding), options.Colors));
                    else GatewayPump.HandleControlFrame(((ControlChunk)one).Control, state, shown.AddRange);
                    if (state.Redirect is not null) break;
                }
            }

            try
            {
                if (shown.Count > 0) await client.WriteAsync([.. shown], ct).ConfigureAwait(false);
            }
            catch (Exception error) when (GatewayClient.IsGone(error))
            {
                return End.ForGood;
            }

            if (state.Redirect is not null) return End.Redirected;
        }
    }

    /// <summary>What is in a message; nothing when it is not one that the client should see.</summary>
    private static IReadOnlyList<Chunk> Read(ControlFrameDecoder decoder, byte[] message)
    {
        try
        {
            return decoder.Feed(Encoding.UTF8.GetString(message));
        }
        catch (ProtocolException)
        {
            return [];
        }
    }

    internal static byte[] Encode(string text, GatewayEncoding encoding) => encoding switch
    {
        GatewayEncoding.Cp437 => Cp437.Encode(text),
        GatewayEncoding.Utf8 => Encoding.UTF8.GetBytes(text),
        _ => WsBytes.ChannelStrToBytes(text),
    };

    private static byte[] ForTelnet(byte[] raw, ColorMode colors) => ColorModes.ApplyColorModeBytes(TelnetWriteTransform(raw), colors);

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
        ws.Options.KeepAliveInterval = TimeSpan.FromSeconds(TerminalDefaults.WsPingInterval);
        ws.Options.KeepAliveTimeout = TimeSpan.FromSeconds(TerminalDefaults.WsPingTimeout);
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(TimeSpan.FromSeconds(TerminalDefaults.WsOpenTimeout));
        try
        {
            await Transports.WebSocketDial.ConnectAsync(ws, uri, limit.Token).ConfigureAwait(false);
            return ws;
        }
        catch (Exception error)
        {
            ws.Dispose();
            if (error is OperationCanceledException && !ct.IsCancellationRequested) throw new WebSocketException("the server does not answer", error);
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
