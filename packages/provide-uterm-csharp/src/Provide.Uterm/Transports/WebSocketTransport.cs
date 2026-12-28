//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Emulator;
using Provide.Uterm.Screen;
using Provide.Uterm.Server;

namespace Provide.Uterm.Transports;

/// <summary>Client WebSocket transport for terminal streams.</summary>
public sealed class WebSocketTransport : IConnectionTransport, IAsyncDisposable
{
    /// <summary>Hard cap on a single reassembled message (bytes).</summary>
    public const int DefaultMaxMessageBytes = 1 * 1024 * 1024;

    internal const int MaxConfiguredBytes = 1 << 24;

    internal static int MessageLimit(int maxMessageBytes) =>
        maxMessageBytes is >= 1 and <= MaxConfiguredBytes
            ? maxMessageBytes
            : throw new ArgumentOutOfRangeException(nameof(maxMessageBytes));

    /// <summary>What comes at once, at most.</summary>
    private const int MostAtOnce = 16 * 1024;

    private ClientWebSocket? _ws;

    // The one read there is. A wait for it may be given up and the read may not: to cancel
    // the read of a ClientWebSocket ends the connection.
    private Task<Message>? _reading;
    private readonly SemaphoreSlim _receiving = new(1, 1);
    private readonly object _lock = new();
    private ConnectOptions _options = new();
    private int _maxMessageBytes = DefaultMaxMessageBytes;

    // The close frame this side sent, recorded before it is sent so a receive that
    // is already waiting attributes the close to us. Reset on every connect.
    private CloseFrame? _sentClose;

    // Set when a send found the peer gone. What came in before is still handed out.
    private bool _isLost;

    /// <summary>Status and reason <see cref="DisconnectAsync"/> sends in its close frame.</summary>
    public static readonly CloseFrame DisconnectFrame = new((int)WebSocketCloseStatus.NormalClosure, "bye");

    /// <summary>What came: bytes, or text when the peer said so; or the peer's goodbye, with nothing in it.</summary>
    internal sealed record Message(byte[] Data, bool IsText, CloseFrame? Close = null)
    {
        /// <summary>It was longer than may be, and is not here.</summary>
        internal bool IsTooLong { get; init; }
    }

    /// <summary>The address that was reached, of a connection to judged addresses.</summary>
    internal IPAddress? Peer { get; private set; }

    public int MaxMessageBytes
    {
        get => _maxMessageBytes;
        set => _maxMessageBytes = value <= 0 ? DefaultMaxMessageBytes : value;
    }

    public async Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
    {
        options = (options ?? new ConnectOptions()).WithDefaults();
        var url = options.Ws.Url;
        if (string.IsNullOrEmpty(url))
        {
            url = $"wss://{host}:{port}";
        }

        // Scheme gate
        if (!url.StartsWith("ws://", StringComparison.OrdinalIgnoreCase) &&
            !url.StartsWith("wss://", StringComparison.OrdinalIgnoreCase))
        {
            throw new ArgumentException("WebSocket URL must use ws:// or wss:// scheme", nameof(options));
        }

        // What is shown of the URL holds no credential, and nor may the cause of a failure.
        var shown = ConnectorSecrets.PlaceOf(url);
        await DisconnectAsync(cancellationToken).ConfigureAwait(false);
        _options = options;
        var ws = new ClientWebSocket();
        ws.Options.KeepAliveInterval = options.Ws.PingInterval;
        ws.Options.KeepAliveTimeout = options.Ws.PingTimeout;
        if (!string.IsNullOrEmpty(options.Ws.Origin))
        {
            ws.Options.SetRequestHeader("Origin", options.Ws.Origin);
        }

        foreach (var (k, v) in options.Ws.Headers)
        {
            ws.Options.SetRequestHeader(k, v);
        }

        ws.Options.CollectHttpResponseDetails = true;
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        cts.CancelAfter(options.Timeout);
        try
        {
            var (place, authorization) = WebSocketDial.PlaceOf(url);
            if (authorization is not null && !options.Ws.Headers.Keys.Contains("Authorization", StringComparer.OrdinalIgnoreCase))
            {
                ws.Options.SetRequestHeader("Authorization", authorization);
            }

            if (options.Addresses is { } judged)
            {
                Peer = await WebSocketDial.ConnectAsync(ws, place, judged, cts.Token);
            }
            else
            {
                await WebSocketDial.ConnectAsync(ws, place, cts.Token);
            }
        }
        catch (Exception refused) when (!cancellationToken.IsCancellationRequested && ws.HttpStatusCode is not (0 or HttpStatusCode.SwitchingProtocols))
        {
            var status = ws.HttpStatusCode;
            ws.Dispose();
            var why = new UpgradeRefusedException(status, refused);
            throw new WebSocketException($"Failed to connect to {shown}: {why.Message}", why);
        }
        catch (Exception ex) when (!cancellationToken.IsCancellationRequested)
        {
            ws.Dispose();

            // One that cannot be read may stand in the text of the cause: a password where the port belongs.
            throw new WebSocketException($"Failed to connect to {shown}", shown == ConnectorSecrets.Mask ? null : ex);
        }

        lock (_lock)
        {
            _ws = ws;
            // A failed write can discard unread data on Windows. Keep one
            // complete message at most, even before the first caller waits.
            _reading = ReadAsync(ws, _maxMessageBytes);
            _sentClose = null;
            _isLost = false;
        }
    }

    public Task DisconnectAsync(CancellationToken cancellationToken = default) => EndAsync(DisconnectFrame, isAnswered: true, cancellationToken);

    /// <summary>End it, and say why. Whether the peer's answer is waited for is up to the caller.</summary>
    private async Task EndAsync(
        CloseFrame why, bool isAnswered, CancellationToken cancellationToken, ClientWebSocket? expected = null)
    {
        ClientWebSocket? ws;
        Task? reading;
        lock (_lock)
        {
            if (expected is not null && expected != _ws) return;
            ws = _ws;
            reading = _reading;
            _ws = null;
            _reading = null;
            _isLost = false;
        }

        if (ws is null)
        {
            return;
        }

        using var patience = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        patience.CancelAfter(_options.Ws.CloseTimeout);
        try
        {
            var isOpen = ws.State == WebSocketState.Open;
            if (isOpen) Volatile.Write(ref _sentClose, why);
            if (isOpen && isAnswered)
            {
                await ws.CloseAsync((WebSocketCloseStatus)why.Code, why.Reason, patience.Token).ConfigureAwait(false);
            }
            else if (isOpen || ws.State == WebSocketState.CloseReceived)
            {
                // To the peer's own close frame this is the answer; the close is still theirs.
                await ws.CloseOutputAsync((WebSocketCloseStatus)why.Code, why.Reason, patience.Token).ConfigureAwait(false);
            }
        }
        catch
        {
            // ignore close races
        }

        ws.Dispose();
        if (reading is not null) await reading.ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
    }

    /// <summary>Send <paramref name="data"/>. If that fails, the connection is over once <see cref="ReceiveAsync"/> has handed out what came before.</summary>
    public async Task SendAsync(byte[] data, CancellationToken cancellationToken = default)
    {
        ClientWebSocket ws;
        lock (_lock)
        {
            ws = !_isLost && _ws is { } open ? open : throw TransportErrors.NotConnected;
        }

        if (data.Length > _maxMessageBytes)
        {
            throw new InvalidOperationException(
                $"WebSocket message size {data.Length} exceeds max {_maxMessageBytes}");
        }

        var type = _options.Ws.SendBinary ? WebSocketMessageType.Binary : WebSocketMessageType.Text;
        try
        {
            await ws.SendAsync(data, type, endOfMessage: true, cancellationToken);
        }
        catch (Exception ex) when (IsSocketFailure(ex))
        {
            lock (_lock) if (_ws == ws) _isLost = true;
            throw new TransportClosedException("connection closed", CloseFromSocket(ws, ex), ex);
        }
    }

    /// <summary>
    /// The next message, whole and however long <paramref name="maxBytes"/> says, or nothing if
    /// none came in time. The connection stays, and the message is for whoever asks next.
    /// </summary>
    public async Task<byte[]> ReceiveAsync(int maxBytes, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        var message = await ReceiveMessageAsync(timeout, cancellationToken).ConfigureAwait(false);
        if (message is not { IsText: true }) return message?.Data ?? [];
        return _options.Ws.TextFrameEncoding switch
        {
            ReceiveEncoding.Cp437 => Cp437.Encode(Encoding.UTF8.GetString(message.Data)),
            ReceiveEncoding.Latin1 => Encoding.Convert(Encoding.UTF8, Encoding.Latin1, message.Data),
            _ => message.Data,
        };
    }

    /// <summary>The next message, or null if none came in time.</summary>
    internal async Task<Message?> ReceiveMessageAsync(TimeSpan timeout, CancellationToken cancellationToken)
    {
        ClientWebSocket ws;
        lock (_lock) ws = _ws ?? throw TransportErrors.NotConnected;
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        cts.CancelAfter(timeout);
        try
        {
            await _receiving.WaitAsync(cts.Token).ConfigureAwait(false);
            try
            {
                return await ReceiveFromAsync(ws, cts.Token).ConfigureAwait(false);
            }
            finally
            {
                _receiving.Release();
            }
        }
        catch (OperationCanceledException) when (cts.IsCancellationRequested && !cancellationToken.IsCancellationRequested)
        {
            return null;
        }
    }

    private async Task<Message> ReceiveFromAsync(ClientWebSocket ws, CancellationToken cancellationToken)
    {
        Task<Message> reading;
        lock (_lock)
        {
            reading = ws == _ws && _reading is { } pending ? pending : throw TransportErrors.NotConnected;
        }

        try
        {
            var message = await reading.WaitAsync(cancellationToken).ConfigureAwait(false);
            if (message.IsTooLong)
            {
                // The rest of it would be read as another one.
                await EndAsync(new((int)WebSocketCloseStatus.MessageTooBig, ""), isAnswered: false, CancellationToken.None, ws).ConfigureAwait(false);
                throw new InvalidOperationException($"WebSocket reassembled message exceeds max {_maxMessageBytes}");
            }

            if (message.Close is not { } received)
            {
                lock (_lock)
                {
                    if (_ws != ws) throw TransportErrors.NotConnected;
                    _reading = ReadAsync(ws, _maxMessageBytes);
                }

                return message;
            }

            var close = TransportClose.FromWebSocketFrames(received, Volatile.Read(ref _sentClose), receivedThenSent: false);
            await EndAsync(DisconnectFrame, isAnswered: true, CancellationToken.None, ws).ConfigureAwait(false);
            throw new TransportClosedException("connection closed", close);
        }
        catch (OperationCanceledException ex) when (ws.State == WebSocketState.Aborted
            && ex.InnerException is WebSocketException or AggregateException { InnerException: WebSocketException })
        {
            // ReadAsync does not take a caller token. A missed pong aborts the socket in
            // ManagedWebSocket itself, so the reference's status is available locally only.
            var close = new TransportClose(CloseInitiator.Local, (int)WebSocketCloseStatus.InternalServerError, "keepalive ping timeout");
            await EndAsync(DisconnectFrame, isAnswered: true, CancellationToken.None, ws).ConfigureAwait(false);
            throw new TransportClosedException("connection closed", close, ex);
        }
        catch (Exception ex) when (IsSocketFailure(ex))
        {
            var close = CloseFromSocket(ws, ex);
            await EndAsync(DisconnectFrame, isAnswered: true, CancellationToken.None, ws).ConfigureAwait(false);
            throw new TransportClosedException(ReceiveFailurePrefix(ex, close), close, ex);
        }
    }

    private static async Task<Message> ReadAsync(ClientWebSocket ws, int most)
    {
        var chunk = new byte[MostAtOnce];
        using var whole = new MemoryStream();
        while (true)
        {
            var result = await ws.ReceiveAsync(chunk, CancellationToken.None).ConfigureAwait(false);
            if (result.MessageType == WebSocketMessageType.Close)
            {
                return new([], false, new CloseFrame((int)(result.CloseStatus ?? WebSocketCloseStatus.Empty), result.CloseStatusDescription ?? ""));
            }

            if (whole.Length + result.Count > most) return new([], false) { IsTooLong = true };
            whole.Write(chunk, 0, result.Count);
            if (result.EndOfMessage) return new(whole.ToArray(), result.MessageType == WebSocketMessageType.Text);
        }
    }

    /// <summary>A send or receive failure that means the socket is gone (not a size or state misuse).</summary>
    internal static bool IsSocketFailure(Exception ex) =>
        ex is WebSocketException or ObjectDisposedException or IOException && ex is not TransportClosedException;

    /// <summary>
    /// Python maps websockets' ConnectionClosed to "Connection closed" and any other
    /// receive failure to "WebSocket receive error". .NET has no ConnectionClosed; its
    /// equivalents are a failure once a close frame was exchanged, and a peer that
    /// dropped the TCP connection without one.
    /// </summary>
    internal static string ReceiveFailurePrefix(Exception ex, TransportClose close) =>
        close.Code is not null
        || ex is WebSocketException { WebSocketErrorCode: WebSocketError.ConnectionClosedPrematurely }
            ? "connection closed"
            : "WebSocket receive error";

    private TransportClose CloseFromSocket(ClientWebSocket ws, Exception ex) =>
        CloseFromFrames(ws.CloseStatus, ws.CloseStatusDescription, Volatile.Read(ref _sentClose), ex);

    /// <summary>
    /// The close a failed send or receive reports: the peer's close frame when the socket
    /// recorded one (<see cref="WebSocket.CloseStatus"/> is the status it received), else
    /// the one this side sent, else unknown; the failure is the detail.
    /// </summary>
    internal static TransportClose CloseFromFrames(
        WebSocketCloseStatus? receivedStatus, string? receivedReason, CloseFrame? sent, Exception ex)
    {
        var received = receivedStatus is { } status ? new CloseFrame((int)status, receivedReason ?? "") : null;
        return TransportClose.FromWebSocketFrames(
            received, sent, receivedThenSent: false, TransportClose.FromException(ex).Detail);
    }

    public bool IsConnected()
    {
        lock (_lock)
        {
            return !_isLost && _ws is { State: WebSocketState.Open };
        }
    }

    public async ValueTask DisposeAsync() => await DisconnectAsync();
}

/// <summary>The other server answered, and not with a WebSocket.</summary>
internal sealed class UpgradeRefusedException(HttpStatusCode status, Exception inner) : Exception(Why(status), inner)
{
    /// <summary>Whether it will say the same again: whoever asks is not let in, or there is nothing there.</summary>
    internal bool IsFinal { get; } = status is HttpStatusCode.Unauthorized or HttpStatusCode.Forbidden or HttpStatusCode.NotFound;

    // Where a redirect leads is not said: that is the other side's to choose.
    private static string Why(HttpStatusCode status) => (int)status is >= 300 and < 400
        ? $"WebSocket upgrade redirect refused: HTTP {(int)status}"
        : $"server rejected WebSocket connection: HTTP {(int)status}";
}
