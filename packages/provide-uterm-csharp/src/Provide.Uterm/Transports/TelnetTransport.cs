//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using Provide.Uterm.Filters;

namespace Provide.Uterm.Transports;

/// <summary>TCP telnet transport with basic IAC negotiation (NAWS/TTYPE).</summary>
public sealed class TelnetTransport : IConnectionTransport, IAsyncDisposable
{
    private TcpClient? _client;
    private NetworkStream? _stream;

    // Set when a send found the peer gone. What came in before is still handed out.
    private bool _isLost;
    private readonly object _lock = new();

    public async Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
    {
        options = (options ?? new ConnectOptions()).WithDefaults();
        var client = new TcpClient();
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        cts.CancelAfter(options.Timeout);
        await (options.Addresses is { } judged
            ? client.ConnectAsync([.. judged], port, cts.Token)
            : client.ConnectAsync(host, port, cts.Token));
        var stream = client.GetStream();
        // Minimal WILL/DO negotiation for NAWS + TTYPE
        await stream.WriteAsync(new byte[]
        {
            InputFilters.Iac, InputFilters.Will, 31, // NAWS
            InputFilters.Iac, InputFilters.Will, 24, // TTYPE
        }, cts.Token);
        // Send NAWS size
        var cols = (ushort)options.Cols;
        var rows = (ushort)options.Rows;
        await stream.WriteAsync(new byte[]
        {
            InputFilters.Iac, InputFilters.Sb, 31,
            (byte)(cols >> 8), (byte)(cols & 0xff),
            (byte)(rows >> 8), (byte)(rows & 0xff),
            InputFilters.Iac, InputFilters.Se,
        }, cts.Token);
        // TTYPE IS
        var term = Encoding.ASCII.GetBytes(options.Term);
        var ttype = new List<byte> { InputFilters.Iac, InputFilters.Sb, 24, 0 };
        ttype.AddRange(term);
        ttype.Add(InputFilters.Iac);
        ttype.Add(InputFilters.Se);
        await stream.WriteAsync(ttype.ToArray(), cts.Token);

        await DisconnectAsync(CancellationToken.None);
        lock (_lock)
        {
            _client = client;
            _stream = stream;
        }
    }

    /// <summary>The address that was reached.</summary>
    internal IPAddress? Peer
    {
        get
        {
            lock (_lock) return (_client?.Client.RemoteEndPoint as IPEndPoint)?.Address;
        }
    }

    public Task DisconnectAsync(CancellationToken cancellationToken = default)
    {
        lock (_lock)
        {
            _stream?.Dispose();
            _client?.Dispose();
            _stream = null;
            _client = null;
            _isLost = false;
        }

        return Task.CompletedTask;
    }

    /// <summary>Send <paramref name="data"/>. If that fails, the connection is over once <see cref="ReceiveAsync"/> has handed out what came before.</summary>
    public async Task SendAsync(byte[] data, CancellationToken cancellationToken = default)
    {
        NetworkStream stream;
        lock (_lock)
        {
            stream = !_isLost && _stream is { } open ? open : throw TransportErrors.NotConnected;
        }

        // Escape IAC
        var escaped = new List<byte>(data.Length);
        foreach (var b in data)
        {
            escaped.Add(b);
            if (b == InputFilters.Iac)
            {
                escaped.Add(InputFilters.Iac);
            }
        }

        try
        {
            await stream.WriteAsync(escaped.ToArray(), cancellationToken);
        }
        catch (IOException ex)
        {
            lock (_lock) _isLost = true;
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
        var buf = new byte[Math.Max(1, maxBytes)];
        while (true)
        {
            int n;
            try
            {
                n = await stream.ReadAsync(buf.AsMemory(0, buf.Length), cts.Token);
            }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
            {
                return Array.Empty<byte>();
            }
            catch (IOException ex)
            {
                await DisconnectAsync(CancellationToken.None);
                throw new TransportClosedException("connection lost", TransportClose.FromSocketError(ex), ex);
            }

            if (n == 0)
            {
                await DisconnectAsync(CancellationToken.None);
                throw new TransportClosedException("connection closed by remote", new TransportClose(CloseInitiator.Remote));
            }

            // What was only negotiation is no output, and no silence either.
            if (StripIac(buf.AsSpan(0, n)) is { Length: > 0 } clean) return clean;
        }
    }

    public bool IsConnected()
    {
        lock (_lock)
        {
            return !_isLost && _client is { Connected: true };
        }
    }

    private static byte[] StripIac(ReadOnlySpan<byte> data)
    {
        using var ms = new MemoryStream(data.Length);
        for (var i = 0; i < data.Length; i++)
        {
            if (data[i] != InputFilters.Iac)
            {
                ms.WriteByte(data[i]);
                continue;
            }

            if (i + 1 >= data.Length)
            {
                break;
            }

            var cmd = data[++i];
            if (cmd == InputFilters.Iac)
            {
                ms.WriteByte(InputFilters.Iac);
                continue;
            }

            if (cmd is InputFilters.Will or InputFilters.Wont or InputFilters.Do or InputFilters.Dont)
            {
                if (i + 1 < data.Length)
                {
                    i++;
                }

                continue;
            }

            if (cmd == InputFilters.Sb)
            {
                while (i + 1 < data.Length)
                {
                    i++;
                    if (data[i] == InputFilters.Iac && i + 1 < data.Length && data[i + 1] == InputFilters.Se)
                    {
                        i++;
                        break;
                    }
                }
            }
        }

        return ms.ToArray();
    }

    public async ValueTask DisposeAsync() => await DisconnectAsync();
}
