//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using Provide.Uterm.Connectors;
using Provide.Uterm.Hub;
using Provide.Uterm.Screen;
using Provide.Uterm.Shell;
using FrameList = System.Collections.Generic.IReadOnlyList<System.Collections.Generic.Dictionary<string, object?>>;

namespace Provide.Uterm.Pty;

internal interface IPtyProgram
{
    // Null is the end, empty is a read that would block.
    byte[]? Read();
    int Write(ReadOnlySpan<byte> bytes);
    Task EndAsync();
}

internal sealed class NativeProgram(SafeUnixFdStream stream) : IPtyProgram
{
    private readonly byte[] _read = new byte[PtyConnector.ReadSize];

    public byte[]? Read()
    {
        var size = stream.ReadOnce(_read);
        return size switch { 0 => null, < 0 => [], _ => _read[..size] };
    }

    public int Write(ReadOnlySpan<byte> bytes) => stream.WriteOnce(bytes);
    public Task EndAsync() => stream.EndAsync();
}

/// <summary>A hosted program on a native terminal. The hub arbitrates who can type.</summary>
internal sealed class PtyConnector : IPolledConnector
{
    internal const int ReadSize = 4096;
    internal const int BufferCap = 32768;
    private const int InputCap = 1 << 20;
    private readonly ProgramConfig _config;
    private readonly Func<IPtyProgram> _start;
    private IPtyProgram? _child;
    private readonly Queue<byte[]> _input = [];
    private int _pending;
    private int _offset;
    private readonly object _gate = new();
    private readonly Decoder _decoder = Encoding.UTF8.GetDecoder();
    private string _screen = "";
    private bool _paused;
    private bool _flowPaused;
    private bool _connected;

    internal PtyConnector(IReadOnlyDictionary<string, object?> config, Func<IPtyProgram>? start = null)
    {
        _config = new ProgramConfig(config);
        _start = start ?? _config.Start;
    }

    public Task OpenAsync(CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        lock (_gate)
        {
            _child = _start();
            _connected = true;
        }

        return Task.CompletedTask;
    }

    public Task EndAsync()
    {
        IPtyProgram? child;
        lock (_gate)
        {
            child = _child;
            _child = null;
            _connected = false;
        }

        return child?.EndAsync() ?? Task.CompletedTask;
    }

    public bool IsConnected()
    {
        lock (_gate) return _connected;
    }

    public Task WaitForOutputAsync(CancellationToken ct) => Task.Delay(15, ct);

    public FrameList Poll()
    {
        lock (_gate)
        {
            if (WriteInput()) return [GetSnapshot()];
            return _connected && !_flowPaused && ReadOutput() ? [GetSnapshot()] : [];
        }
    }

    private bool ReadOutput()
    {
        byte[]? bytes;
        try { bytes = _child!.Read(); }
        catch (IOException) { bytes = null; }
        if (bytes is null)
        {
            _connected = false;
            return false;
        }

        if (bytes.Length == 0) return false;
        var chars = new char[_decoder.GetCharCount(bytes, false)];
        _decoder.GetChars(bytes, chars, false);
        _screen = CodePoints.Last(_screen + new string(chars), BufferCap);
        return true;
    }

    public Task<FrameList> AnswerInputAsync(string data, CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        lock (_gate)
        {
            if (_connected && data.Length > 0 && Encoding.UTF8.GetByteCount(data) <= InputCap - _pending)
            {
                var bytes = Encoding.UTF8.GetBytes(data);
                _input.Enqueue(bytes);
                _pending += bytes.Length;
                WriteInput();
            }

            return Task.FromResult<FrameList>([GetSnapshot()]);
        }
    }

    private bool WriteInput()
    {
        while (_connected && _input.TryPeek(out var next))
        {
            int written;
            try { written = _child!.Write(next.AsSpan(_offset, Math.Min(ReadSize, next.Length - _offset))); }
            catch (IOException)
            {
                // A failed write can precede the final read, even when flow is paused.
                var received = false;
                while (ReadOutput()) received = true;
                _connected = false;
                return received;
            }

            if (written <= 0) break;
            _pending -= written;
            _offset += written;
            if (_offset == next.Length)
            {
                _input.Dequeue();
                _offset = 0;
            }
        }

        return false;
    }

    public FrameList HandleControl(string action)
    {
        lock (_gate)
        {
            switch (action)
            {
                case "pause": _paused = true; break;
                case "step" or "resume": _paused = false; break;
                case "flow_pause": _flowPaused = true; return [];
                case "flow_resume": _flowPaused = false; return [];
            }

            return [GetSnapshot()];
        }
    }

    public FrameList SetMode(string mode) =>
        [new() { ["type"] = "worker_hello", ["input_mode"] = ProgramConfig.ValidateMode(mode) }, GetSnapshot()];

    public FrameList ClearScreen()
    {
        lock (_gate)
        {
            _screen = "";
            return [GetSnapshot()];
        }
    }

    public Dictionary<string, object?> GetSnapshot()
    {
        lock (_gate)
        {
            return new()
            {
                ["type"] = "snapshot", ["screen"] = _screen, ["cursor"] = new { row = 0, col = 0 },
                ["cols"] = _config.Cols, ["rows"] = _config.Rows,
                // Wire change indicator only.
                ["screen_hash"] = Convert.ToHexStringLower(MD5.HashData(Encoding.UTF8.GetBytes(_screen))),
                ["cursor_at_end"] = true, ["has_trailing_space"] = false, ["prompt_detected"] = null,
                ["ts"] = ShellFrames.NowTs(),
            };
        }
    }

    public string GetAnalysis()
    {
        lock (_gate) return $"PTYConnector command={PyText.PyRepr(_config.Command)} connected={_connected} paused={_paused} "
            + $"inject={_config.Inject} cols={_config.Cols} rows={_config.Rows} buffer_len={CodePoints.Count(_screen)}";
    }
}
