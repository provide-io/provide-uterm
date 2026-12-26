//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.CaptureState;
using Provide.Uterm.Connectors;
using Provide.Uterm.Emulator;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.Shell;
using FrameList = System.Collections.Generic.IReadOnlyList<System.Collections.Generic.Dictionary<string, object?>>;

namespace Provide.Uterm.Pty;

/// <summary>A terminal observed over a Unix socket. The session outlives individual producers.</summary>
internal sealed class CaptureConnector : IPolledConnector
{
    internal const byte ChannelStdout = 0x01;
    internal const byte ChannelStdin = 0x02;
    internal const byte ChannelConnect = 0x03;
    internal const byte ChannelStats = 0x04;
    internal const byte ChannelGeometry = 0x05;
    internal const byte ChannelInput = 0x06;

    private const int ReplayLimit = 512 * 1024;
    private readonly string _id;
    private readonly object _gate = new();
    private readonly Decoder _decoder = Encoding.UTF8.GetDecoder();
    private readonly CaptureSocket _socket;
    private readonly string _path;
    private readonly int _mode;
    private string? _configuredInput;
    private string? _inputPath;
    private Socket? _input;
    private TerminalEmulator _screen;
    private int _cols;
    private int _rows;
    private (int, int) _configuredSize;
    private string _buffer = "";
    private string _replay = "";
    private string _stats = "";
    private string? _latest;
    private int _connections;
    private long _typed;
    private volatile bool _connected;

    private readonly CaptureStateStore? _state;
    private readonly Queue<string> _scrollback = new();
    private bool _dirty;

    internal CaptureConnector(string id, IReadOnlyDictionary<string, object?> config, CaptureStateStore? state = null)
    {
        _id = id;
        var settings = Options(config, 80, 24);
        _path = settings.Path;
        _mode = settings.Mode;
        _socket = new CaptureSocket(_path, _mode);
        _configuredSize = (_cols, _rows) = (settings.Cols, settings.Rows);
        _inputPath = _configuredInput = settings.Input;
        _screen = new TerminalEmulator(_cols, _rows, encoding: ReceiveEncoding.Utf8);
        if (state?.Current(id) is not { } record) return;
        _state = state;
        if (record.Screen is { } ansi && record.Cols is >= 1 and <= 1000 && record.Rows is >= 1 and <= 1000)
        {
            // Snapshot rows are LF-separated. A terminal needs CR too, even for a full row.
            var painted = ansi.Replace("\n", "\r\n", StringComparison.Ordinal);
            _buffer = CodePoints.Last(painted, 65536);
            _replay = CodePoints.Last(painted, ReplayLimit);
            (_cols, _rows) = ((int)record.Cols, (int)record.Rows);
            _screen = new TerminalEmulator(_cols, _rows, encoding: ReceiveEncoding.Utf8);
            _screen.Process(Encoding.UTF8.GetBytes(painted));
        }
        foreach (var line in record.Scrollback.TakeLast(state.ScrollbackLines)) _scrollback.Enqueue(line);
        AttachScrollback();
    }

    private void AttachScrollback()
    {
        if (_state is not { ScrollbackLines: > 0 } state) return;
        _screen.Screen.OnScroll = line =>
        {
            if (_scrollback.Count >= state.ScrollbackLines) _scrollback.Dequeue();
            _scrollback.Enqueue(line);
        };
    }

    internal Task SaveAsync()
    {
        lock (_gate)
        {
            if (!_dirty || _state is null) return Task.CompletedTask;
            _state.KeepScreen(_id, _screen.AnsiScreen(), _cols, _rows, [.. _scrollback]);
            _dirty = false;
            return _state.SaveAsync(_id);
        }
    }

    private static (string Path, int Mode, int Cols, int Rows, string? Input) Options(
        IReadOnlyDictionary<string, object?> config, int cols, int rows)
    {
        ConnectorConfig.RefuseUnknown(config,
            ["socket_path", "socket_mode", "stdin_socket_path", "input_mode", "cols", "rows", "connect_timeout_s"],
            "unknown config keys for CaptureConnector: ");
        if (config.GetValueOrDefault("socket_path") is not string path)
            throw new ArgumentException("CaptureConnector requires 'socket_path' in connector_config");
        CaptureSocket.Validate(path);
        var raw = config.GetValueOrDefault("socket_mode", 384);
        if (raw is not (int or long)) throw new ArgumentException("capture socket mode must be an integer: 0o600 or 0o660");
        var mode = ConnectorConfig.Whole(config, "socket_mode", 384);
        if (mode is not (384 or 432)) throw new ArgumentException($"capture socket mode must be 0o600 or 0o660, got: 0o{Convert.ToString(mode, 8)}");
        cols = ConnectorConfig.Whole(config, "cols", cols);
        rows = ConnectorConfig.Whole(config, "rows", rows);
        if (!ValidSize(cols, rows)) throw new ArgumentException("capture dimensions must be between 1 and 1000");
        var input = config.GetValueOrDefault("stdin_socket_path") as string;
        if (!string.IsNullOrEmpty(input)) _ = new UnixDomainSocketEndPoint(CaptureSocket.Validate(input));
        if (config.TryGetValue("connect_timeout_s", out var timeout) && !double.IsFinite(Bridge.PyValue.Number(timeout, double.NaN)))
            throw new ArgumentException("invalid connect_timeout_s");
        return (path, mode, cols, rows, string.IsNullOrEmpty(input) ? null : input);
    }

    private static bool ValidSize(int cols, int rows) => cols is >= 1 and <= 1000 && rows is >= 1 and <= 1000;

    internal void ValidateChange(IReadOnlyDictionary<string, object?> config)
    {
        lock (_gate) _ = Options(config, _cols, _rows);
    }

    internal bool Reconfigure(IReadOnlyDictionary<string, object?> config)
    {
        lock (_gate)
        {
            var changed = Options(config, _cols, _rows);
            if (changed.Path != _path || changed.Mode != _mode) return false;
            if (changed.Input != _configuredInput) ChangeInput(_configuredInput = changed.Input);
            if (_configuredSize != (changed.Cols, changed.Rows))
            {
                _configuredSize = (changed.Cols, changed.Rows);
                Resize(changed.Cols, changed.Rows);
            }

            return true;
        }
    }

    public async Task OpenAsync(CancellationToken ct)
    {
        await _socket.OpenAsync(ct).ConfigureAwait(false);
        _connected = true;
    }

    public async Task EndAsync()
    {
        _connected = false;
        lock (_gate) ChangeInput(null);
        await _socket.EndAsync().ConfigureAwait(false);
        await SaveAsync().ConfigureAwait(false);
    }

    public bool IsConnected() => _connected;

    public Task WaitForOutputAsync(CancellationToken ct) => _socket.WaitAsync(ct);

    public FrameList Poll() => Apply(_socket.Drain());

    internal FrameList Apply(IEnumerable<CaptureFrame> frames)
    {
        lock (_gate)
        {
            var text = new StringBuilder();
            var (cols, rows) = (_cols, _rows);
            foreach (var frame in frames)
            {
                var data = frame.Data;
                switch (frame.Channel)
                {
                    case ChannelStdout:
                        var chars = new char[_decoder.GetCharCount(data, false)];
                        _decoder.GetChars(data, chars, false);
                        text.Append(new string(chars).Replace("\r\n", "\n", StringComparison.Ordinal).Replace("\n", "\r\n", StringComparison.Ordinal));
                        break;
                    case ChannelStdin: _typed++; break;
                    case ChannelConnect:
                        _connections = Math.Min(100, _connections + 1);
                        _latest = CodePoints.First(Encoding.UTF8.GetString(data), 4096);
                        break;
                    case ChannelStats: _stats = CodePoints.First(Encoding.UTF8.GetString(data), 200); break;
                    case ChannelGeometry:
                        if (ParseGeometry(data) is { } size) (cols, rows) = size;
                        break;
                    case ChannelInput when _configuredInput is null:
                        if (ParseInputPath(data) is not { } path) break;
                        if (path.Length == 0) ChangeInput(null);
                        else if (frame.Peer is { } pid && IsLogin(pid)) Announce(path);
                        break;
                }
            }

            List<Dictionary<string, object?>> result = [];
            if (text.Length > 0)
            {
                var said = text.ToString();
                _screen.Process(Encoding.UTF8.GetBytes(said));
                _buffer = CodePoints.Last(_buffer + said, 65536);
                _replay = CodePoints.Last(_replay + said, ReplayLimit);
                var clear = Math.Max(_replay.LastIndexOf("\u001b[2J", StringComparison.Ordinal),
                    Math.Max(_replay.LastIndexOf("\u001b[?1049h", StringComparison.Ordinal), _replay.LastIndexOf("\u001bc", StringComparison.Ordinal)));
                if (clear > 0) _replay = _replay[clear..];
                result.Add(new() { ["type"] = "term", ["data"] = said });
            }

            if (Resize(cols, rows)) result.Add(GetSnapshot());
            _dirty |= result.Count != 0;
            return result;
        }
    }

    internal static (int Cols, int Rows)? ParseGeometry(ReadOnlySpan<byte> data)
    {
        if (data.Length != 4) return null;
        var width = BinaryPrimitives.ReadUInt16BigEndian(data);
        var height = BinaryPrimitives.ReadUInt16BigEndian(data[2..]);
        return ValidSize(width, height) ? (width, height) : null;
    }

    // An empty payload withdraws the path. Malformed input leaves it unchanged.
    internal static string? ParseInputPath(ReadOnlySpan<byte> data)
    {
        if (data.IsEmpty) return string.Empty;
        if (data.Length > 4096 || data[0] != '/' || !System.Text.Unicode.Utf8.IsValid(data)) return null;
        return Encoding.UTF8.GetString(data);
    }

    private bool Resize(int cols, int rows)
    {
        if ((cols, rows) == (_cols, _rows)) return false;
        (_cols, _rows) = (cols, rows);
        _screen = new TerminalEmulator(cols, rows, encoding: ReceiveEncoding.Utf8);
        _screen.Process(Encoding.UTF8.GetBytes(_replay));
        AttachScrollback();
        return true;
    }

    // A producer may only name the conventional socket of its own login.
    private bool IsLogin(int pid)
    {
        if (!OperatingSystem.IsLinux() || CaptureRecord.LoginOf(_id) is not { } login) return false;
        try
        {
            for (var steps = 0; steps < 64 && pid > 0; steps++)
            {
                if (login.Pid == pid) return true;
                var parent = File.ReadLines($"/proc/{pid}/status").FirstOrDefault(line => line.StartsWith("PPid:", StringComparison.Ordinal));
                if (parent is null || !int.TryParse(parent.AsSpan(5), out pid)) break;
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }

        return false;
    }

    internal string? InputPath => _inputPath;

    internal void Announce(string path)
    {
        if (_configuredInput is not null) return;
        var prefix = _path.EndsWith(".sock", StringComparison.Ordinal) ? _path[..^5] : _path;
        if (path.Length == 0 || path == prefix + ".stdin.sock") ChangeInput(path.Length == 0 ? null : path);
    }

    private void ChangeInput(string? path)
    {
        _inputPath = path;
        _input?.Dispose();
        _input = null;
    }

    public async Task<FrameList> AnswerInputAsync(string data, CancellationToken ct)
    {
        string path;
        Socket input;
        lock (_gate)
        {
            if (!_connected || _inputPath is null) return [];
            path = _inputPath;
            input = _input ??= new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified);
        }

        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ct);
        limit.CancelAfter(TimeSpan.FromSeconds(5));
        try
        {
            if (!input.Connected) await input.ConnectAsync(new UnixDomainSocketEndPoint(path), limit.Token).ConfigureAwait(false);
            using var stream = new NetworkStream(input, ownsSocket: false);
            await stream.WriteAsync(Encoding.UTF8.GetBytes(data), limit.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is SocketException or IOException or ObjectDisposedException or OperationCanceledException)
        {
            lock (_gate) if (input == _input) ChangeInput(path);
            ct.ThrowIfCancellationRequested();
        }

        return [];
    }

    public FrameList HandleControl(string action) => [];

    public FrameList SetMode(string mode) => [new() { ["type"] = "worker_hello", ["input_mode"] = ProgramConfig.ValidateMode(mode) }];

    public FrameList ClearScreen()
    {
        lock (_gate)
        {
            _screen.Reset();
            _dirty = true;
            _buffer = _replay = "";
            return [new() { ["type"] = "term", ["data"] = "" }];
        }
    }

    public Dictionary<string, object?> GetSnapshot()
    {
        lock (_gate)
        {
            var screen = _screen.AnsiScreen();
            var cursor = _screen.GetSnapshot().Cursor;
            return new()
            {
                ["type"] = "snapshot", ["screen"] = screen, ["cursor"] = new Dictionary<string, object?> { ["x"] = cursor.X, ["y"] = cursor.Y },
                ["cols"] = _cols, ["rows"] = _rows,
                ["screen_hash"] = Convert.ToHexStringLower(MD5.HashData(Encoding.UTF8.GetBytes(screen))),
                ["cursor_at_end"] = true, ["has_trailing_space"] = false, ["prompt_detected"] = null, ["ts"] = ShellFrames.NowTs(),
            };
        }
    }

    public string GetAnalysis()
    {
        lock (_gate) return $"CaptureConnector socket={PyText.PyRepr(_path)} connected={_connected} buffer_len={CodePoints.Count(_buffer)} "
            + $"stdin_keystrokes={_typed} outbound_connections={_connections} shim[{(_stats.Length > 0 ? _stats : "no report yet")}]"
            + (_latest is null ? "" : $" recent_connect={PyText.PyRepr(_latest)}");
    }
}
