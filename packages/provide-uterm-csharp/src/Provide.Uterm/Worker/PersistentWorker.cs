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
    private readonly TerminalEmulator _terminal;
    private readonly TerminalEmulator _remoteScreen;
    private readonly Func<string, string>? _filter;
    private readonly string? _cwd;
    private readonly Dictionary<string, string> _env;
    private SpawnedTerminal? _program;
    private CancellationTokenSource? _stop;
    private readonly TaskCompletionSource _ended = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private Feed? _local;
    private Feed? _remote;
    private bool _started;

    [GeneratedRegex(@"\A[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}\z")]
    private static partial Regex Id();

    public PersistentWorker(string workerId, string socketPath, IReadOnlyList<string> command,
        string? server = null, string? token = null, int cols = 80, int rows = 24,
        string? cwd = null, IReadOnlyDictionary<string, string>? env = null, Func<string, string>? remoteFilter = null,
        string? foreground = null, string? background = null)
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
        ValidateSize(cols, rows);
        if (cwd is not null && (!Path.IsPathFullyQualified(cwd) || cwd.Contains('\0')))
            throw new ArgumentException("expected absolute working directory");
        _env = env is null ? [] : new(env, StringComparer.Ordinal);
        if (_env.Any(pair => !EnvName().IsMatch(pair.Key) || pair.Value is null || pair.Value.Contains('\0')))
            throw new ArgumentException("invalid worker environment");
        _cwd = cwd;
        _terminal = new(cols, rows, encoding: ReceiveEncoding.Utf8, workerMode: true,
            foreground: foreground, background: background);
        _remoteScreen = remoteFilter is null ? _terminal : new(cols, rows, encoding: ReceiveEncoding.Utf8, workerMode: true);
        _filter = remoteFilter;
        CheckPath(socketPath);
        _token = token;
        _path = socketPath;
        _command = [.. command];
    }

    [GeneratedRegex(@"\A[A-Za-z_][A-Za-z0-9_]*\z")]
    private static partial Regex EnvName();

    private static void ValidateSize(int cols, int rows)
    {
        if (cols is < 1 or > 512 || rows is < 1 or > 256) throw new ArgumentException("invalid terminal size");
    }

    /// <summary>Whether the local interactive slot is occupied.</summary>
    public bool Attached { get { lock (_sync) return _local is not null; } }

    /// <summary>Read a copy of the local terminal independently of its attachments.</summary>
    public Session.Snapshot Snapshot()
    {
        lock (_sync)
        {
            var screen = _terminal.GetSnapshot();
            screen.Cursor = new Session.Cursor { X = screen.Cursor.X, Y = screen.Cursor.Y };
            return screen;
        }
    }

    public async Task ShutdownAsync()
    {
        lock (_sync)
        {
            if (!_started) return;
            _stop?.Cancel();
        }
        await _ended.Task.ConfigureAwait(false);
    }

    public Task SendAsync(string text, CancellationToken cancellationToken = default) =>
        SendAsync(Encoding.UTF8.GetBytes(text), cancellationToken);

    public async Task SendAsync(ReadOnlyMemory<byte> data, CancellationToken cancellationToken = default)
    {
        if (data.Length > 65536) throw new ArgumentException("worker input too large");
        SpawnedTerminal program;
        CancellationTokenSource stop;
        lock (_sync)
        {
            program = _program ?? throw new InvalidOperationException("worker is not running");
            stop = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _stop!.Token);
        }
        using (stop) await TypeAsync(program, data, stop.Token).ConfigureAwait(false);
    }

    public void Resize(int cols, int rows)
    {
        ValidateSize(cols, rows);
        lock (_sync)
        {
            var program = _program ?? throw new InvalidOperationException("worker is not running");
            program.Resize(cols, rows);
            _terminal.Resize(cols, rows);
            if (_filter is not null) _remoteScreen.Resize(cols, rows);
        }
    }

    private string Filter(string text)
    {
        if (_filter is null || text.Length == 0) return text;
        try
        {
            var filtered = _filter(text);
            return filtered is { Length: <= 65536 } && Encoding.UTF8.GetByteCount(filtered) <= 65536 ? filtered : "";
        }
        catch (Exception)
        {
            // A failing filter can drop data, but must never reveal the original.
            return "";
        }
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

    /// <summary>Local resize frame. Double literal 0x1d in ordinary input.</summary>
    public static byte[] ResizeFrame(int cols, int rows)
    {
        ValidateSize(cols, rows);
        return [0x1d, 0x52, (byte)(cols >> 8), (byte)(cols & 255), (byte)(rows >> 8), (byte)(rows & 255)];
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
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        lock (_sync)
        {
            if (_started) throw new InvalidOperationException("worker already started");
            _started = true;
            _stop = stop;
        }
        try { await ServeAsync(stop, stop.Token).ConfigureAwait(false); }
        finally
        {
            lock (_sync) { _program = null; _stop = null; }
            _ready.TrySetCanceled();
            _ended.TrySetResult();
        }
    }

    private async Task ServeAsync(CancellationTokenSource stop, CancellationToken cancellationToken)
    {
        if (OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("local workers require Unix");
        CheckPath(_path);
        await SocketOwnership.RecoverAsync(_path, cancellationToken).ConfigureAwait(false);
        SpawnedTerminal? child = null;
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
            cancellationToken.ThrowIfCancellationRequested();
            await using var program = SpawnedTerminal.Start(_command, _terminal.Cols, _terminal.Rows, _cwd, _env);
            child = program;
            lock (_sync) _program = program;
            _ready.TrySetResult();
            var local = AcceptAsync(listener, program, stop.Token);
            var remote = _endpoint is null ? Task.CompletedTask : ConnectAsync(program, _endpoint, stop.Token);
            var output = PumpAsync(program, stop.Token);
            await Task.WhenAny(output, local).ConfigureAwait(false);
            lock (_sync) _program = null;
            await stop.CancelAsync().ConfigureAwait(false);
            program.HangUp();
            try { await Task.WhenAll(output, local, remote).ConfigureAwait(false); }
            catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
        }
        finally
        {
            ExitCode = child?.ExitCode;
            SocketOwnership.RemoveSame(_path, entry);
            if (marker is not null) SocketOwnership.RemoveSame(marker, entry);
            await _typing.WaitAsync(CancellationToken.None).ConfigureAwait(false);
            _typing.Release();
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
        var replies = new StringBuilder();
        _terminal.Screen.WriteProcessInput = reply => replies.Append(reply);
        while (!ct.IsCancellationRequested)
        {
            var count = await program.ReadAsync(buffer, ct).ConfigureAwait(false);
            if (count == 0) return;
            var decoded = TerminalEmulator.DecodeStream(decoder, buffer.AsSpan(0, count));
            var filtered = Filter(decoded);
            lock (_sync)
            {
                var local = _terminal.ProcessWorker(decoded);
                if (_prompt is null && local.Length != 0) _local?.Send(EscapeForClient(Encoding.UTF8.GetBytes(local)));
                var text = _filter is null ? local : _remoteScreen.ProcessWorker(filtered);
                if (text.Length != 0) _remote?.Send(Encoding.UTF8.GetBytes(ControlChannel.ControlChannelCodec.EncodeTerminalData(text)));
            }
            if (replies.Length > 0)
            {
                await TypeAsync(program, Encoding.ASCII.GetBytes(replies.ToString()), ct).ConfigureAwait(false);
                replies.Clear();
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
            feed.Send(Repaint());
            _local = feed;
        }

        NotifyAttachment(true);

        async Task ReadAsync()
        {
            var buffer = new byte[4096];
            var held = 0;
            while (await stream.ReadAsync(buffer.AsMemory(held), end.Token).ConfigureAwait(false) is var count and > 0)
            {
                var available = held + count;
                var start = 0;
                while (start < available)
                {
                    var escape = Array.IndexOf(buffer, (byte)0x1d, start, available - start);
                    var until = escape < 0 ? available : escape;
                    if (until > start && !PromptActive())
                        await TypeAsync(program, buffer.AsMemory(start, until - start), end.Token).ConfigureAwait(false);
                    start = until;
                    if (available - start < 2) break;
                    if (buffer[start + 1] == 0x1d)
                    {
                        if (!PromptActive()) await TypeAsync(program, buffer.AsMemory(start, 1), end.Token).ConfigureAwait(false);
                        start += 2;
                    }
                    else if (buffer[start + 1] == 'K')
                    {
                        if (available - start < 7) break;
                        var length = buffer[start + 6];
                        if (length > 4) return;
                        if (available - start < 7 + length) break;
                        Reply(buffer.AsSpan(start + 2, 5 + length));
                        start += 7 + length;
                    }
                    else if (buffer[start + 1] == 0x52)
                    {
                        if (available - start < 6) break;
                        var cols = buffer[start+2] * 256 + buffer[start+3];
                        var rows = buffer[start+4] * 256 + buffer[start+5];
                        if (cols is < 1 or > 512 || rows is < 1 or > 256) return;
                        Resize(cols, rows);
                        start += 6;
                    }
                    else return;
                }
                held = available - start;
                Array.Copy(buffer, start, buffer, 0, held);
            }
        }

        try
        {
            var sending = feed.WriteAsync(bytes => stream.WriteAsync(bytes, end.Token).AsTask());
            await ExchangeAsync(ReadAsync(), sending, end).ConfigureAwait(false);
        }
        catch (Exception error) when (error is IOException or OperationCanceledException or SocketException or InvalidOperationException)
        {
            // The attachment is gone. The PTY is still ours.
        }
        finally
        {
            lock (_sync)
            {
                _local = null;
                FinishPrompt(null);
            }
            NotifyAttachment(false);
        }
    }

    private static async Task ExchangeAsync(Task reading, Task writing, CancellationTokenSource end)
    {
        await Task.WhenAny(reading, writing).ConfigureAwait(false);
        await end.CancelAsync().ConfigureAwait(false);
        await Task.WhenAll(reading, writing).ConfigureAwait(false);
    }
}
