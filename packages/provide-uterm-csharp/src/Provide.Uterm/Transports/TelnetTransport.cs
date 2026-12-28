//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using Provide.Uterm.Filters;

namespace Provide.Uterm.Transports;

/// <summary>
/// A telnet client (RFC 854). It offers to send bytes as they are and to go without
/// go-aheads, and says how large the terminal is and of which type when it is asked.
/// </summary>
public sealed class TelnetTransport : IConnectionTransport, IAsyncDisposable
{
    /// <summary>The most that is kept of a command whose end does not come.</summary>
    internal const int MaxUnread = 256 * 1024;

    /// <summary>How many answers may wait for a peer that does not read; further ones are not given.</summary>
    private const int MaxWaitingAnswers = 256;

    private const byte Binary = 0, Echo = 1, NoGoAhead = 3, TerminalType = 24, WindowSize = 31;
    private const byte Is = 0, Send = 1;

    /// <summary>What is said first.</summary>
    internal static readonly byte[] Offer =
        [InputFilters.Iac, InputFilters.Will, Binary, InputFilters.Iac, InputFilters.Will, NoGoAhead];

    private readonly List<byte> _unread = [];

    // What either side said of an option already is not said again; else both could go on for ever.
    private readonly HashSet<(byte Command, byte Option)> _said = [];
    private string _term = "";
    private int _cols;
    private int _rows;
    private int _waitingAnswers;

    private TcpClient? _client;
    private NetworkStream? _stream;

    // One bounded read survives a later write failure. Only a caller's wait may
    // time out. A partial receive leaves the rest in this connection's buffer.
    private readonly SemaphoreSlim _receiving = new(1, 1);
    private byte[] _buffer = [];
    private int _offset;
    private Task<int>? _reading;

    // Set when a send found the peer gone. What came in before is still handed out.
    private bool _isLost;
    private readonly object _lock = new();

    public async Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
    {
        options = (options ?? new ConnectOptions()).WithDefaults();
        await DisconnectAsync(CancellationToken.None);
        var client = new TcpClient();
        try
        {
            using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            cts.CancelAfter(options.Timeout);
            await (options.Addresses is { } judged
                ? client.ConnectAsync([.. judged], port, cts.Token)
                : client.ConnectAsync(host, port, cts.Token));
            await client.GetStream().WriteAsync(Offer, cts.Token);
        }
        catch
        {
            client.Dispose();
            throw;
        }

        lock (_lock)
        {
            _said.UnionWith([(InputFilters.Will, Binary), (InputFilters.Will, NoGoAhead)]);
            (_term, _cols, _rows) = (options.Term, options.Cols, options.Rows);
            _client = client;
            _stream = client.GetStream();
            _buffer = new byte[16 * 1024];
            _reading = _stream.ReadAsync(_buffer).AsTask();
        }
    }

    /// <summary>Tell the other side how large the terminal is now.</summary>
    public async Task SetSizeAsync(int cols, int rows, CancellationToken cancellationToken = default)
    {
        NetworkStream stream;
        lock (_lock)
        {
            stream = !_isLost && _stream is { } open ? open : throw TransportErrors.NotConnected;
            (_cols, _rows) = (cols, rows);
        }

        await stream.WriteAsync(Size(cols, rows), cancellationToken);
    }

    private static byte[] About(byte option, ReadOnlySpan<byte> what) =>
        [InputFilters.Iac, InputFilters.Sb, option, .. TelnetParser.Escape(what), InputFilters.Iac, InputFilters.Se];

    private static byte[] Size(int cols, int rows) => About(WindowSize, [(byte)(cols >> 8), (byte)cols, (byte)(rows >> 8), (byte)rows]);

    /// <summary>The address that was reached.</summary>
    internal IPAddress? Peer
    {
        get
        {
            lock (_lock) return (_client?.Client.RemoteEndPoint as IPEndPoint)?.Address;
        }
    }

    public Task DisconnectAsync(CancellationToken cancellationToken = default) => EndAsync(null);

    private async Task EndAsync(NetworkStream? expected)
    {
        Task? reading;
        lock (_lock)
        {
            if (expected is not null && expected != _stream) return;
            reading = _reading;
            _reading = null;
            _buffer = [];
            _offset = 0;
            _stream?.Dispose();
            _client?.Dispose();
            _stream = null;
            _client = null;
            _isLost = false;
            _unread.Clear();
            _said.Clear();
        }

        if (reading is not null) await reading.ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
    }

    /// <summary>Send <paramref name="data"/>. If that fails, the connection is over once <see cref="ReceiveAsync"/> has handed out what came before.</summary>
    public async Task SendAsync(byte[] data, CancellationToken cancellationToken = default)
    {
        NetworkStream stream;
        lock (_lock)
        {
            stream = !_isLost && _stream is { } open ? open : throw TransportErrors.NotConnected;
        }

        // A terminal sends DEL for Backspace, and most servers that speak telnet expect BS.
        var escaped = TelnetParser.Escape(data.Select(one => one == 0x7F ? (byte)0x08 : one).ToArray());
        try
        {
            await stream.WriteAsync(escaped, cancellationToken);
        }
        catch (IOException ex)
        {
            lock (_lock) if (_stream == stream) _isLost = true;
            throw new TransportClosedException("send failed", TransportClose.FromSocketError(ex), ex);
        }
    }

    public async Task<byte[]> ReceiveAsync(int maxBytes, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        NetworkStream stream;
        lock (_lock)
        {
            stream = _stream ?? throw TransportErrors.NotConnected;
        }

        using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        cts.CancelAfter(timeout);
        try
        {
            await _receiving.WaitAsync(cts.Token).ConfigureAwait(false);
            try
            {
                return await ReceiveFromAsync(stream, Math.Max(1, maxBytes), cts.Token).ConfigureAwait(false);
            }
            finally
            {
                _receiving.Release();
            }
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            return [];
        }
        catch (IOException ex) when (ex is not TransportClosedException)
        {
            await EndAsync(stream).ConfigureAwait(false);
            throw new TransportClosedException("connection lost", TransportClose.FromSocketError(ex), ex);
        }
    }

    private async Task<byte[]> ReceiveFromAsync(NetworkStream stream, int limit, CancellationToken cancellationToken)
    {
        while (true)
        {
            Task<int> reading;
            lock (_lock)
            {
                reading = stream == _stream && _reading is { } pending ? pending : throw TransportErrors.NotConnected;
            }

            var n = await reading.WaitAsync(cancellationToken).ConfigureAwait(false);
            byte[]? text;
            lock (_lock)
            {
                if (stream != _stream) throw TransportErrors.NotConnected;
                if (n == 0)
                {
                    // A command that was begun and never ended is text.
                    text = [.. _unread];
                }
                else
                {
                    var count = Math.Min(limit, n - _offset);
                    text = Accept(stream, _buffer.AsSpan(_offset, count));
                    _offset += count;
                    if (_offset == n && text is not null)
                    {
                        _offset = 0;
                        _reading = stream.ReadAsync(_buffer).AsTask();
                    }
                }
            }

            if (text is null)
            {
                await EndAsync(stream).ConfigureAwait(false);
                throw new TransportClosedException(
                    $"telnet receive buffer exceeded {MaxUnread} bytes (likely IAC SB without IAC SE) \u2014 closing connection",
                    new TransportClose(CloseInitiator.Local, Reason: "receive buffer exceeded"));
            }

            if (n == 0)
            {
                await EndAsync(stream).ConfigureAwait(false);
                if (text.Length > 0) return TelnetParser.Parse(text, isFinal: true).Text;
                throw new TransportClosedException("connection closed by remote", new TransportClose(CloseInitiator.Remote));
            }

            // Negotiation alone is neither output nor silence.
            if (text.Length > 0) return text;
        }
    }

    public bool IsConnected()
    {
        lock (_lock)
        {
            return !_isLost && _client is { Connected: true };
        }
    }

    /// <summary>The text in what came, and what it asks for answered; null when a command has no end.</summary>
    private byte[]? Accept(NetworkStream stream, ReadOnlySpan<byte> data)
    {
        // The caller holds the connection lock while it consumes the read.
        _unread.AddRange(data);
        var (text, events, consumed) = TelnetParser.Parse(System.Runtime.InteropServices.CollectionsMarshal.AsSpan(_unread));
        _unread.RemoveRange(0, consumed);
        if (_unread.Count > MaxUnread) return null;
        byte[] answer = [.. events.SelectMany(AnswerTo)];
        if (answer.Length == 0 || _waitingAnswers >= MaxWaitingAnswers) return text;
        _waitingAnswers++;

        // Not waited for: the other side may read only once it has been read.
        _ = AnswerAsync(stream, answer);
        return text;
    }

    private async Task AnswerAsync(NetworkStream stream, byte[] answer)
    {
        try
        {
            await stream.WriteAsync(answer).ConfigureAwait(false);
        }
        catch (Exception gone) when (gone is IOException or ObjectDisposedException)
        {
            // Whoever reads next is told.
        }
        finally
        {
            lock (_lock) _waitingAnswers--;
        }
    }

    private IEnumerable<byte> AnswerTo(TelnetEvent asked)
    {
        if (asked.IsSubnegotiation) return asked is { Option: TerminalType, Body: [Send, ..] } ? Type() : [];
        _said.Add((asked.Command, asked.Option));
        return asked.Command switch
        {
            InputFilters.Do => asked.Option switch
            {
                Binary or NoGoAhead => Say(InputFilters.Will),
                WindowSize => [.. Say(InputFilters.Will), .. Size(_cols, _rows)],
                TerminalType => [.. Say(InputFilters.Will), .. Type()],
                _ => Say(InputFilters.Wont),
            },
            InputFilters.Will => Say(asked.Option is Echo or NoGoAhead or Binary ? InputFilters.Do : InputFilters.Dont),
            InputFilters.Dont => Say(InputFilters.Wont),
            _ => Say(InputFilters.Dont),
        };

        IEnumerable<byte> Say(byte command) => _said.Add((command, asked.Option)) ? [InputFilters.Iac, command, asked.Option] : [];
        byte[] Type() => About(TerminalType, [Is, .. Encoding.ASCII.GetBytes(_term)]);
    }

    public async ValueTask DisposeAsync() => await DisconnectAsync();
}
