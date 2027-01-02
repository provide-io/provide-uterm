//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Text;
using Provide.Uterm.Overlay;

namespace Provide.Uterm.Worker;

public sealed partial class PersistentWorker
{
    private sealed record Prompt(uint Id, LocalOverlay Validator)
    {
        internal TaskCompletionSource<string?> Result { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
    }

    private readonly TaskCompletionSource _ready = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private Prompt? _prompt;
    private uint _nextId;

    /// <summary>Completes when the child and its listener are available.</summary>
    public Task Ready => _ready.Task;

    /// <summary>After RunAsync completes, the program's exit status, or 128 plus the terminating signal when known.</summary>
    public int? ExitCode { get; private set; }

    /// <summary>Reports the local attachment changing, independently of remote viewers.</summary>
    public event Action<bool>? AttachmentChanged;

    private void NotifyAttachment(bool attached)
    {
        if (AttachmentChanged is not { } handlers) return;
        foreach (var handler in handlers.GetInvocationList())
        {
            try { ((Action<bool>)handler)(attached); }
            catch (Exception) { /* A failed observer cannot own the terminal's lifetime. */ }
        }
    }

    /// <summary>Ask the currently attached local client for a single key. Cancellation or no viewer yields null.</summary>
    public async Task<string?> PromptAsync(string label, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        if (timeout <= TimeSpan.Zero || timeout > TimeSpan.FromDays(1)) throw new ArgumentOutOfRangeException(nameof(timeout));
        Prompt prompt;
        lock (_sync)
        {
            var validator = new LocalOverlay(label, _terminal.Cols);
            if (_local is null || _program is null || cancellationToken.IsCancellationRequested) return null;
            if (_prompt is not null) throw new InvalidOperationException("a local prompt is already pending");
            prompt = new Prompt(++_nextId, validator);
            var frame = new byte[10 + Encoding.UTF8.GetByteCount(label)];
            frame[0] = 0x1d;
            frame[1] = (byte)'P';
            BinaryPrimitives.WriteUInt32BigEndian(frame.AsSpan(2), prompt.Id);
            BinaryPrimitives.WriteUInt16BigEndian(frame.AsSpan(6), (ushort)_terminal.Cols);
            BinaryPrimitives.WriteUInt16BigEndian(frame.AsSpan(8), (ushort)(frame.Length - 10));
            Encoding.UTF8.GetBytes(label, frame.AsSpan(10));
            _prompt = prompt;
            _local.Send(frame);
        }

        try { return await prompt.Result.Task.WaitAsync(timeout, cancellationToken).ConfigureAwait(false); }
        catch (Exception ex) when (ex is TimeoutException or OperationCanceledException) { return null; }
        finally
        {
            lock (_sync)
            {
                if (_prompt == prompt) FinishPrompt(null);
            }
        }
    }

    private bool PromptActive() { lock (_sync) return _prompt is not null; }

    private void Reply(ReadOnlySpan<byte> frame)
    {
        lock (_sync)
        {
            if (_prompt is not { } current || BinaryPrimitives.ReadUInt32BigEndian(frame) != current.Id) return;
            var bytes = frame[5..];
            var result = current.Validator.Feed(bytes);
            FinishPrompt(result.Key is { } key && Encoding.UTF8.GetByteCount(key) == bytes.Length ? key : null);
        }
    }

    private void FinishPrompt(string? key)
    {
        if (_prompt is not { } current) return;
        _prompt = null;
        current.Validator.Cancel();
        if (_local is not null)
        {
            byte[] end = [0x1d, (byte)'E', 0, 0, 0, 0];
            BinaryPrimitives.WriteUInt32BigEndian(end.AsSpan(2), current.Id);
            _local.Send(end);
            _local.Send(Repaint());
        }
        current.Result.TrySetResult(key);
    }

    private static byte[] EscapeForClient(byte[] data)
    {
        var escapes = data.AsSpan().Count((byte)0x1d);
        if (escapes == 0) return data;
        var output = new byte[data.Length + escapes];
        var offset = 0;
        foreach (var b in data)
        {
            output[offset++] = b;
            if (b == 0x1d) output[offset++] = b;
        }
        return output;
    }

    private static string Paint(Emulator.TerminalEmulator screen) =>
        "\x1b[2J\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l"
        + "\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[H" + screen.AnsiScreen().Replace("\n", "\r\n", StringComparison.Ordinal);

    private byte[] Repaint() => EscapeForClient(Encoding.UTF8.GetBytes(Paint(_terminal)));
}
