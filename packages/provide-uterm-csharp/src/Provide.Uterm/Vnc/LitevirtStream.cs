//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using Google.Protobuf;
using Google.Protobuf.WellKnownTypes;
using Grpc.Core;
using Grpc.Net.Client;

namespace Provide.Uterm.Vnc;

/// <summary>
/// A duplex RFB stream over LiteVirt.ProxyVNC. Its protobuf messages have
/// a single bytes field numbered 1, wire-compatible with BytesValue.
/// </summary>
internal sealed class LitevirtStream : Stream
{
    private static readonly Marshaller<BytesValue> Wire = Marshallers.Create<BytesValue>(
        value => value.ToByteArray(), data => BytesValue.Parser.ParseFrom(data));
    private static readonly Method<BytesValue, BytesValue> Proxy = new(MethodType.DuplexStreaming,
        "litevirt.v1.LiteVirt", "ProxyVNC", Wire, Wire);

    private readonly GrpcChannel _channel;
    private readonly AsyncDuplexStreamingCall<BytesValue, BytesValue> _call;
    private readonly SemaphoreSlim _writes = new(1, 1);
    private ReadOnlyMemory<byte> _remaining;
    private int _closed;

    private LitevirtStream(GrpcChannel channel, string machine)
    {
        _channel = channel;
        var headers = new Metadata { { "x-vm-name", machine } };
        _call = channel.CreateCallInvoker().AsyncDuplexStreamingCall(Proxy, null, new CallOptions(headers));
    }

    internal static bool PlainAllowed(IPAddress[] addresses) =>
        addresses.Length > 0 && addresses.All(ip => IPAddress.IsLoopback(ip.IsIPv4MappedToIPv6 ? ip.MapToIPv4() : ip));

    internal static async Task<LitevirtStream> OpenAsync(string host, int port, IPAddress[] addresses, bool plain,
        string machine, Func<IPAddress[], int, CancellationToken, Task<TcpClient>> dial, CancellationToken ct)
    {
        if (plain && !PlainAllowed(addresses)) throw new ArgumentException("insecure_no_tls requires loopback");
        // Keep the hostname for HTTP/2 authority and TLS verification. Dial
        // only addresses already checked by the egress guard.
        var uri = new UriBuilder(plain ? "http" : "https", host, port).Uri;
        var handler = new SocketsHttpHandler
        {
            UseProxy = false, AllowAutoRedirect = false,
            ConnectCallback = async (_, token) =>
            {
                var tcp = await dial(addresses, port, token).ConfigureAwait(false);
                try { return tcp.GetStream(); }
                catch { tcp.Dispose(); throw; }
            },
        };
        var channel = GrpcChannel.ForAddress(uri, new GrpcChannelOptions { HttpHandler = handler, DisposeHttpClient = true });
        try
        {
            var stream = new LitevirtStream(channel, machine);
            await stream._call.ResponseHeadersAsync.WaitAsync(ct).ConfigureAwait(false);
            return stream;
        }
        catch
        {
            channel.Dispose();
            throw;
        }
    }

    public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
    {
        if (buffer.IsEmpty) return 0;
        while (_remaining.IsEmpty)
        {
            if (!await _call.ResponseStream.MoveNext(cancellationToken).ConfigureAwait(false)) return 0;
            _remaining = _call.ResponseStream.Current.Value.Memory;
        }

        var length = Math.Min(buffer.Length, _remaining.Length);
        _remaining[..length].CopyTo(buffer);
        _remaining = _remaining[length..];
        return length;
    }

    public override async ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
    {
        await _writes.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            while (!buffer.IsEmpty)
            {
                var size = Math.Min(65536, buffer.Length);
                var frame = new BytesValue { Value = ByteString.CopyFrom(buffer.Span[..size]) };
                await _call.RequestStream.WriteAsync(frame, cancellationToken).ConfigureAwait(false);
                buffer = buffer[size..];
            }
        }
        finally { _writes.Release(); }
    }

    public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
        ReadAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();

    public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken) =>
        WriteAsync(buffer.AsMemory(offset, count), cancellationToken).AsTask();

    public override void Write(byte[] buffer, int offset, int count)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        WriteAsync(buffer.AsMemory(offset, count), limit.Token).AsTask().GetAwaiter().GetResult();
    }

    public override int Read(byte[] buffer, int offset, int count) =>
        ReadAsync(buffer.AsMemory(offset, count)).AsTask().GetAwaiter().GetResult();

    protected override void Dispose(bool disposing)
    {
        if (disposing && Interlocked.Exchange(ref _closed, 1) == 0)
        {
            _call.Dispose();
            _channel.Dispose();
        }
        base.Dispose(disposing);
    }

    public override void Flush() { }
    public override bool CanRead => true;
    public override bool CanWrite => true;
    public override bool CanSeek => false;
    public override long Length => throw new NotSupportedException();
    public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();
}
