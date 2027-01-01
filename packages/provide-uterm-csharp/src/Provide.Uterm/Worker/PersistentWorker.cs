//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Channels;
using Provide.Uterm.Emulator;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Worker;

/// <summary>Own one foreground program independently of its local and remote viewers.</summary>
public sealed partial class PersistentWorker
{
    private readonly string _path;
    private readonly string[] _command;
    private readonly string? _endpoint;
    private readonly string? _token;
    private readonly object _sync = new();
    private readonly SemaphoreSlim _typing = new(1);
    private readonly TerminalEmulator _terminal = new(80, 24, encoding: ReceiveEncoding.Utf8);
    private Feed? _local;
    private Feed? _remote;
    private bool _started;

    [GeneratedRegex(@"\A[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}\z")]
    private static partial Regex Id();

    public PersistentWorker(string workerId, string socketPath, IReadOnlyList<string> command,
        string? server = null, string? token = null)
    {
        if (!Id().IsMatch(workerId)) throw new ArgumentException("invalid worker id");
        if (command.Count is 0 or > 4096 || string.IsNullOrEmpty(command[0])
            || command.Any(arg => arg is null || arg.Contains('\0') || Encoding.UTF8.GetByteCount(arg) >= 131072))
            throw new ArgumentException("invalid worker command");
        if (server is not null)
        {
            if (!Uri.TryCreate(server, UriKind.Absolute, out var uri) || uri.Scheme is not ("https" or "http" or "wss" or "ws")
                || uri.Host.Length == 0 || uri.UserInfo.Length != 0 || uri.Query.Length != 0 || uri.Fragment.Length != 0 || uri.Port == 0)
                throw new ArgumentException("invalid server URL");
            var builder = new UriBuilder(uri)
            {
                Scheme = uri.Scheme is "https" or "wss" ? "wss" : "ws",
                Path = uri.AbsolutePath.TrimEnd('/') + "/ws/worker/" + workerId + "/term",
            };
            _endpoint = builder.Uri.AbsoluteUri;
        }
        if (token is not null && (server is null || token.Length is 0 or > 8192 || token.Any(c => c is <= ' ' or > '~')))
            throw new ArgumentException("invalid worker token");
        CheckPath(socketPath);
        _token = token;
        _path = socketPath;
        _command = [.. command];
    }

    private static void CheckPath(string path)
    {
        if (!NativeUnixPty.IsSupported) throw new PlatformNotSupportedException("local workers require Linux or macOS");
        if (!path.StartsWith('/') || path.Contains('\0') || Encoding.UTF8.GetByteCount(path) > 100
            || Path.GetFileName(path) is "" or "." or ".." || Path.GetFullPath(path) != path)
            throw new ArgumentException("expected absolute socket path of at most 100 bytes");
        var (parent, error) = UnixFiles.Look(Path.GetDirectoryName(path)!);
        if (error != 0 || !parent.IsDirectory || parent.User != UnixFiles.User || (parent.Permissions & 0x3F) != 0)
            throw new ArgumentException("worker socket requires a private directory owned by this user");
    }

    /// <summary>Open a local raw duplex stream. Dispose it to detach without stopping the program.</summary>
    public static async Task<NetworkStream> AttachAsync(string socketPath, CancellationToken cancellationToken = default)
    {
        CheckPath(socketPath);
        var (entry, error) = UnixFiles.Look(socketPath);
        if (error != 0 || !entry.IsSocket || entry.Permissions != 0x180 || entry.User != UnixFiles.User)
            throw new ArgumentException("expected a private worker socket");
        var socket = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try
        {
            await socket.ConnectAsync(new UnixDomainSocketEndPoint(socketPath), cancellationToken).ConfigureAwait(false);
            return new NetworkStream(socket, ownsSocket: true);
        }
        catch
        {
            socket.Dispose();
            throw;
        }
    }

    // Own cleanup explicitly. A UnixDomainSocketEndPoint listener unlinks its
    // path automatically on Dispose, even if another file replaced it.
    private sealed class OwnedAddress(string path) : EndPoint
    {
        public override AddressFamily AddressFamily => AddressFamily.Unix;
        public override SocketAddress Serialize() => new UnixDomainSocketEndPoint(path).Serialize();
        public override EndPoint Create(SocketAddress address) => new UnixDomainSocketEndPoint(path).Create(address);
    }

    /// <summary>Run to program exit or cancellation. The same worker cannot start twice.</summary>
    public async Task RunAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("local workers require Unix");
        lock (_sync)
        {
            if (_started) throw new InvalidOperationException("worker already started");
            _started = true;
        }
        CheckPath(_path);
        await SocketOwnership.RecoverAsync(_path, cancellationToken).ConfigureAwait(false);
        if (UnixFiles.Look(_path).Error != UnixFiles.NotFound) throw new IOException("worker socket path already exists");
        using var listener = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        try { listener.Bind(new OwnedAddress(_path)); }
        catch (SocketException error)
        {
            throw new IOException($"worker socket bind failed ({error.NativeErrorCode})", error);
        }
        var entry = UnixFiles.Look(_path).Found;
        string? marker = null;
        try
        {
            if (!entry.IsSocket || entry.User != UnixFiles.User) throw new IOException("cannot verify worker socket");
            File.SetUnixFileMode(_path, UnixFileMode.UserRead | UnixFileMode.UserWrite);
            listener.Listen(4);
            marker = SocketOwnership.Track(_path);
            await using var program = SpawnedTerminal.Start(_command);
            using var stop = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            var local = AcceptAsync(listener, program, stop.Token);
            var remote = _endpoint is null ? Task.CompletedTask : ConnectAsync(program, _endpoint, stop.Token);
            var output = PumpAsync(program, stop.Token);
            await Task.WhenAny(output, local).ConfigureAwait(false);
            await stop.CancelAsync().ConfigureAwait(false);
            program.HangUp();
            try { await Task.WhenAll(output, local, remote).ConfigureAwait(false); }
            catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
        }
        finally
        {
            SocketOwnership.RemoveSame(_path, entry);
            if (marker is not null) SocketOwnership.RemoveSame(marker, entry);
            _typing.Dispose();
        }
    }

    // An absent or stalled viewer must never hold up a program. Disconnect a
    // slow reader so that reconnect starts from a fresh, consistent screen.
    private sealed class Feed(CancellationTokenSource end)
    {
        private readonly Channel<byte[]> _frames = Channel.CreateBounded<byte[]>(64);
        private int _queued;

        internal void Send(byte[] bytes)
        {
            if (Interlocked.Add(ref _queued, bytes.Length) > 2 * 1024 * 1024 || !_frames.Writer.TryWrite(bytes))
                end.Cancel();
        }

        internal async Task WriteAsync(Func<byte[], Task> write)
        {
            await foreach (var bytes in _frames.Reader.ReadAllAsync(end.Token).ConfigureAwait(false))
            {
                await write(bytes).ConfigureAwait(false);
                Interlocked.Add(ref _queued, -bytes.Length);
            }
        }
    }

    private async Task PumpAsync(SpawnedTerminal program, CancellationToken ct)
    {
        var buffer = new byte[4096];
        var decoder = Encoding.UTF8.GetDecoder();
        while (!ct.IsCancellationRequested)
        {
            var count = await program.ReadAsync(buffer, ct).ConfigureAwait(false);
            if (count == 0) return;
            lock (_sync)
            {
                _terminal.Process(buffer.AsSpan(0, count));
                _local?.Send(buffer[..count]);
                var text = TerminalEmulator.DecodeStream(decoder, buffer.AsSpan(0, count));
                if (text.Length != 0) _remote?.Send(Encoding.UTF8.GetBytes(ControlChannel.ControlChannelCodec.EncodeTerminalData(text)));
            }
        }
    }

    private async Task TypeAsync(SpawnedTerminal program, ReadOnlyMemory<byte> bytes, CancellationToken ct)
    {
        await _typing.WaitAsync(ct).ConfigureAwait(false);
        try { await program.WriteAsync(bytes, ct).ConfigureAwait(false); }
        finally { _typing.Release(); }
    }

    private async Task AcceptAsync(Socket listener, SpawnedTerminal program, CancellationToken ct)
    {
        var active = Task.CompletedTask;
        try
        {
            while (!ct.IsCancellationRequested)
            {
                var socket = await listener.AcceptAsync(ct).ConfigureAwait(false);
                if (!active.IsCompleted) socket.Dispose();
                else active = LocalAsync(socket, program, ct);
            }
        }
        finally { await active.ConfigureAwait(false); }
    }

    private async Task LocalAsync(Socket socket, SpawnedTerminal program, CancellationToken ct)
    {
        using var stream = new NetworkStream(socket, ownsSocket: true);
        using var end = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var feed = new Feed(end);
        lock (_sync)
        {
            var repaint = "\x1b[2J\x1b[H" + _terminal.AnsiScreen().Replace("\n", "\r\n", StringComparison.Ordinal);
            feed.Send(Encoding.UTF8.GetBytes(repaint));
            _local = feed;
        }

        async Task ReadAsync()
        {
            var buffer = new byte[4096];
            while (await stream.ReadAsync(buffer, end.Token).ConfigureAwait(false) is var count and > 0)
                await TypeAsync(program, buffer.AsMemory(0, count), end.Token).ConfigureAwait(false);
        }

        try
        {
            var sending = feed.WriteAsync(bytes => stream.WriteAsync(bytes, end.Token).AsTask());
            await ExchangeAsync(ReadAsync(), sending, end).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or SocketException)
        {
            // The attachment is gone. The PTY is still ours.
        }
        finally { lock (_sync) _local = null; }
    }

    private static async Task ExchangeAsync(Task reading, Task writing, CancellationTokenSource end)
    {
        await Task.WhenAny(reading, writing).ConfigureAwait(false);
        await end.CancelAsync().ConfigureAwait(false);
        await Task.WhenAll(reading, writing).ConfigureAwait(false);
    }
}
