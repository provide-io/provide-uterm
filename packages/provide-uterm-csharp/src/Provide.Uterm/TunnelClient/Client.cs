//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Defaults;
using Provide.Uterm.Transports;

namespace Provide.Uterm.TunnelClient;

/// <summary>
/// Async WebSocket tunnel client. Port of packages/provide-uterm-go/tunnelclient Client.
/// </summary>
public sealed class Client : IAsyncDisposable
{
    private readonly string _wsUrl;
    private readonly string _token;
    private readonly object _gate = new();
    private ClientWebSocket? _conn;
    private readonly SemaphoreSlim _writeLock = new(1, 1);

    /// <summary>The controls, the breaks of lines and paragraphs, and the marks of direction.</summary>
    private const string UnseenPattern = @"[\x00-\x1f\x7f-\x9f\u200e\u200f\u2028-\u202e\u2066-\u2069]";

    /// <summary>Maximum size of one inbound message across all fragments, including the tunnel header.</summary>
    public int MaxMessageBytes { get; }

    public Client(string wsUrl, string token = "", int maxMessageBytes = WebSocketTransport.DefaultMaxMessageBytes)
    {
        MaxMessageBytes = WebSocketTransport.MessageLimit(maxMessageBytes);
        _wsUrl = wsUrl;
        _token = token;
    }

    public bool Connected
    {
        get
        {
            lock (_gate)
            {
                return _conn is { State: WebSocketState.Open };
            }
        }
    }

    /// <summary>How long the server has to say goodbye.</summary>
    private static readonly TimeSpan ToSayGoodbye = TimeSpan.FromSeconds(1);

    /// <summary>How long it may take in one message. One that takes nothing is as good as gone.</summary>
    private static readonly TimeSpan ToTakeIn = TimeSpan.FromSeconds(30);

    /// <summary>Whether an error of sending or receiving says that the tunnel has ended, or that nobody waits for it any more.</summary>
    internal static bool IsEnd(Exception error) =>
        error is WebSocketException or IOException or InvalidOperationException or OperationCanceledException;

    public Task ConnectAsync(CancellationToken cancellationToken = default) => ConnectPinnedAsync(null, cancellationToken);

    internal async Task ConnectPinnedAsync(HttpMessageInvoker? invoker, CancellationToken cancellationToken)
    {
        var ws = new ClientWebSocket();
        // One that does not answer to that has gone without a word.
        ws.Options.KeepAliveInterval = TimeSpan.FromSeconds(TerminalDefaults.WsPingInterval);
        ws.Options.KeepAliveTimeout = TimeSpan.FromSeconds(TerminalDefaults.WsPingTimeout);
        if (!string.IsNullOrEmpty(_token))
        {
            ws.Options.SetRequestHeader("Authorization", "Bearer " + _token);
        }

        using var limit = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        limit.CancelAfter(TimeSpan.FromSeconds(TerminalDefaults.WsOpenTimeout));
        try
        {
            if (invoker is null) await Transports.WebSocketDial.ConnectToldAsync(ws, new Uri(_wsUrl), limit.Token).ConfigureAwait(false);
            else await ws.ConnectAsync(new Uri(_wsUrl), invoker, limit.Token).ConfigureAwait(false);
        }
        catch
        {
            ws.Dispose();
            throw;
        }

        lock (_gate)
        {
            _conn = ws;
        }
    }

    /// <summary>End the tunnel. The server is told, and not waited for long.</summary>
    public async Task CloseAsync()
    {
        ClientWebSocket? conn;
        lock (_gate)
        {
            conn = _conn;
            _conn = null;
        }

        if (conn is null)
        {
            return;
        }

        using var limit = new CancellationTokenSource(ToSayGoodbye);
        try
        {
            if (conn.State == WebSocketState.Open)
            {
                await conn.CloseAsync(WebSocketCloseStatus.NormalClosure, "", limit.Token)
                    .ConfigureAwait(false);
            }
        }
        catch
        {
        }
        finally
        {
            conn.Dispose();
        }
    }

    public async Task SendFrameAsync(byte[] frame, CancellationToken cancellationToken = default)
    {
        var conn = Current();
        await _writeLock.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            limit.CancelAfter(ToTakeIn);
            await conn.SendAsync(frame, WebSocketMessageType.Binary, true, limit.Token)
                .ConfigureAwait(false);
        }
        finally
        {
            _writeLock.Release();
        }
    }

    public Task SendDataAsync(ReadOnlyMemory<byte> data, CancellationToken cancellationToken = default) =>
        SendFrameAsync(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, data.Span), cancellationToken);

    public Task SendControlAsync(IReadOnlyDictionary<string, object?> msg, CancellationToken cancellationToken = default) =>
        SendFrameAsync(TunnelCodec.EncodeControl(msg), cancellationToken);

    public async Task<TunnelFrame> RecvAsync(CancellationToken cancellationToken = default) =>
        TunnelCodec.DecodeFrame(await RecvMessageAsync(cancellationToken).ConfigureAwait(false));

    /// <summary>The next message as it came, which need not be a frame.</summary>
    internal async Task<byte[]> RecvMessageAsync(CancellationToken cancellationToken = default)
    {
        var conn = Current();
        var buffer = new ArraySegment<byte>(new byte[64 * 1024]);
        using var ms = new MemoryStream();
        WebSocketReceiveResult result;
        do
        {
            result = await conn.ReceiveAsync(buffer, cancellationToken).ConfigureAwait(false);
            if (result.MessageType == WebSocketMessageType.Close)
            {
                throw new InvalidOperationException("tunnelclient: connection closed");
            }

            if (ms.Length + result.Count > MaxMessageBytes)
            {
                conn.Abort();
                throw new IOException("tunnelclient: message exceeds receive limit");
            }

            ms.Write(buffer.Array!, buffer.Offset, result.Count);
        }
        while (!result.EndOfMessage);

        return ms.ToArray();
    }

    /// <summary>
    /// What the server said when it ended the tunnel; often nothing at all. It is shown in a
    /// terminal, so without what one would act on or what would hide the text beside it.
    /// </summary>
    internal string WhyEnded
    {
        get
        {
            lock (_gate) return Regex.Replace(_conn?.CloseStatusDescription ?? "", UnseenPattern, "").Trim();
        }
    }

    private ClientWebSocket Current()
    {
        lock (_gate)
        {
            if (_conn is null || _conn.State != WebSocketState.Open)
            {
                throw new InvalidOperationException("tunnelclient: not connected");
            }

            return _conn;
        }
    }

    public async ValueTask DisposeAsync() => await CloseAsync().ConfigureAwait(false);
}
