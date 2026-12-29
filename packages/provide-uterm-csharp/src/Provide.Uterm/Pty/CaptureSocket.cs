//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using Provide.Uterm.Platform;

namespace Provide.Uterm.Pty;

internal sealed record CaptureFrame(byte Channel, byte[] Data, int? Peer = null);

/// <summary>Local producers send a channel byte, a big-endian length and a payload.</summary>
internal sealed class CaptureSocket(string path, int mode)
{
    internal const int FrameLimit = 16 * 1024 * 1024;
    internal const int QueueLimit = 4096;
    private const int MaxProducers = 4;
    private readonly CancellationTokenSource _stop = new();
    private readonly Queue<CaptureFrame> _queue = [];
    private TaskCompletionSource _ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private int _waiting;
    private Socket? _listener;
    private int _ended;
    private Task _serving = Task.CompletedTask;

    internal static string Validate(string path)
    {
        if (path.Contains('\0')) throw new ArgumentException("socket path contains null byte");
        if (!path.StartsWith('/')) throw new ArgumentException("socket path must be an absolute path");
        return path;
    }

    internal async Task OpenAsync(CancellationToken ct)
    {
        _listener = await BindAsync(path, mode, ct).ConfigureAwait(false);
        _serving = ServeAsync(_listener, _stop.Token);
    }

    internal static async Task<Socket> BindAsync(string path, int mode, CancellationToken ct)
    {
        if (OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("capture requires a Unix socket");
        var address = new UnixDomainSocketEndPoint(Validate(path));
        var (entry, error) = UnixFiles.Look(path);
        if (error == 0)
        {
            if (!entry.IsSocket) throw new ArgumentException("capture path is not a socket");
            using var probe = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
            using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
            limit.CancelAfter(TimeSpan.FromMilliseconds(100));
            try
            {
                await probe.ConnectAsync(address, limit.Token).ConfigureAwait(false);
                throw new ArgumentException("capture socket is in use");
            }
            catch (SocketException ex) when (ex.SocketErrorCode == SocketError.ConnectionRefused)
            {
                if (UnixFiles.Look(path).Found == entry) File.Delete(path);
            }
        }

        var listener = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try
        {
            listener.Bind(address);
            File.SetUnixFileMode(path, (UnixFileMode)mode);
            listener.Listen(MaxProducers);
            return listener;
        }
        catch
        {
            listener.Dispose();
            throw;
        }
    }

    internal async Task EndAsync()
    {
        if (Interlocked.Exchange(ref _ended, 1) != 0) return;
        _stop.Cancel();
        _listener?.Dispose();
        await _serving.ConfigureAwait(false);
        _stop.Dispose();
    }

    private async Task ServeAsync(Socket listener, CancellationToken ct)
    {
        List<Task> producers = [];
        try
        {
            while (true)
            {
                if (producers.Count == MaxProducers) await Task.WhenAny(producers).ConfigureAwait(false);
                // Shutdown may have released a producer slot and disposed the listener.
                ct.ThrowIfCancellationRequested();
                producers.RemoveAll(task => task.IsCompleted);
                var socket = await listener.AcceptAsync(ct).ConfigureAwait(false);
                producers.Add(ReceiveAsync(socket, ct));
            }
        }
        catch (Exception error) when (ct.IsCancellationRequested && error is OperationCanceledException or SocketException or ObjectDisposedException)
        {
            // The listener was closed.
        }
        finally
        {
            await Task.WhenAll(producers).ConfigureAwait(false);
        }
    }

    private async Task ReceiveAsync(Socket socket, CancellationToken ct)
    {
        using var stream = new NetworkStream(socket, ownsSocket: true);
        var peer = Peer(socket)?.Pid;
        try { await ReadFramesAsync(stream, frame => Enqueue(frame with { Peer = peer }), ct).ConfigureAwait(false); }
        catch (Exception error) when (error is IOException or SocketException or OperationCanceledException)
        {
            // A producer may leave mid-frame. Other producers keep their own boundaries.
        }
    }

    internal static async Task ReadFramesAsync(Stream stream, Action<CaptureFrame> receive, CancellationToken ct)
    {
        var header = new byte[5];
        while (await stream.ReadAtLeastAsync(header, header.Length, false, ct).ConfigureAwait(false) == header.Length)
        {
            var length = BinaryPrimitives.ReadUInt32BigEndian(header.AsSpan(1));
            if (length > FrameLimit) return;
            var payload = new byte[length];
            if (await stream.ReadAtLeastAsync(payload, payload.Length, false, ct).ConfigureAwait(false) != payload.Length) return;
            receive(new CaptureFrame(header[0], payload));
        }
    }

    internal void Enqueue(CaptureFrame frame)
    {
        lock (_queue)
        {
            while (_queue.Count == QueueLimit || _waiting + frame.Data.Length > FrameLimit)
                _waiting -= _queue.Dequeue().Data.Length;
            _queue.Enqueue(frame);
            _waiting += frame.Data.Length;
            _ready.TrySetResult();
        }
    }

    internal Task WaitAsync(CancellationToken ct)
    {
        lock (_queue) return _ready.Task.WaitAsync(ct);
    }

    internal CaptureFrame[] Drain()
    {
        lock (_queue)
        {
            var frames = _queue.ToArray();
            _queue.Clear();
            _waiting = 0;
            if (_ready.Task.IsCompleted) _ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
            return frames;
        }
    }

    // Linux SO_PEERCRED returns pid, uid, gid. No verified peer means no announced input path.
    internal static (int Pid, uint User)? Peer(Socket socket)
    {
        if (!OperatingSystem.IsLinux()) return null;
        var size = 12;
        var credentials = new int[3];
        return getsockopt(socket.SafeHandle, 1, 17, credentials, ref size) == 0 && size == 12 ? (credentials[0], unchecked((uint)credentials[1])) : null;
    }

    [DllImport("libc")]
    private static extern int getsockopt(SafeSocketHandle file, int level, int name, [Out] int[] value, ref int length);
}
