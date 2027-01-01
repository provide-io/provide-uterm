//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers;
using System.Text;
using Provide.Uterm.Vt;

namespace Provide.Uterm.Overlay;

/// <summary>Pending, key or cancelled. Only a key has a value.</summary>
public readonly record struct OverlayEvent(string Kind, string? Key = null);

/// <summary>A single-use prompt displayed on a local attachment only.</summary>
public sealed class LocalOverlay
{
    private enum Mode { Text, Escape, Sequence, Mouse, Paste, ControlString, Done }

    private const string PasteEnd = "\x1b[201~";
    private readonly byte[] _prefix = new byte[5];
    private Mode _mode;
    private int _length;
    private int _left;
    private bool _escaped;
    private string? _prompt;

    /// <summary>Validate a visible label, reserving the last column to avoid wrap.</summary>
    public LocalOverlay(string prompt, int cols)
    {
        if (cols is < 2 or > 2048)
            throw new ArgumentOutOfRangeException(nameof(cols));
        if (prompt is null || prompt.Length > 2 * cols || prompt.Trim(' ').Length == 0)
            throw new ArgumentException("Expected a visible single-line prompt.", nameof(prompt));

        var remaining = prompt.AsSpan();
        while (!remaining.IsEmpty)
        {
            if (Rune.DecodeFromUtf16(remaining, out var rune, out var used) != OperationStatus.Done)
                throw new ArgumentException("Invalid Unicode.", nameof(prompt));
            var width = Wcwidth.RuneWidth(rune.Value);
            if (width <= 0 || width >= cols)
                throw new ArgumentException("Prompt contains an unsafe character or does not fit.", nameof(prompt));
            remaining = remaining[used..];
            cols -= width;
        }
        _prompt = prompt;
    }

    /// <summary>Draw on the local screen. Continue updating the program's emulator.</summary>
    public string Draw() => _mode == Mode.Done
        ? ""
        : $"\u001b7\u001b[H\u001b[0m\u001b[2K\u001b[7m{_prompt}\u001b[0m\u001b8";

    /// <summary>Stop waiting on disconnect or timeout.</summary>
    public OverlayEvent Cancel()
    {
        _mode = Mode.Done;
        Array.Clear(_prefix);
        return new("cancelled");
    }

    /// <summary>Return the trusted current repaint exactly once. Call in a finally block.</summary>
    public string Restore(string screen)
    {
        Cancel();
        if (_prompt is null) return "";
        _prompt = null;
        return screen;
    }

    /// <summary>Consume the whole read locally, swallowing split escape sequences and bracketed paste.</summary>
    public OverlayEvent Feed(ReadOnlySpan<byte> data)
    {
        if (_mode == Mode.Done) return Cancel();
        foreach (var b in data)
        {
            if (Push(b) is { } result)
            {
                Cancel();
                return result;
            }
        }
        return new("pending");
    }

    private OverlayEvent? Push(byte b)
    {
        switch (_mode)
        {
            case Mode.Text:
                if (_length == 0 && b == 27)
                {
                    _mode = Mode.Escape;
                    break;
                }
                _prefix[_length++] = b;
                var status = Rune.DecodeFromUtf8(_prefix.AsSpan(0, _length), out var rune, out _);
                if (status == OperationStatus.NeedMoreData) break;
                if (status != OperationStatus.Done || Wcwidth.RuneWidth(rune.Value) <= 0) return Cancel();
                return new OverlayEvent("key", rune.ToString());
            case Mode.Escape:
                if (b is 91 or 79)
                {
                    _prefix[_length++] = b;
                    _mode = Mode.Sequence;
                }
                else if ("]PX^_".Contains((char)b)) _mode = Mode.ControlString;
                else return Cancel();
                break;
            case Mode.Sequence:
                if (b is >= 0x40 and <= 0x7e)
                {
                    var prefix = _prefix.AsSpan(0, _length);
                    if (prefix.SequenceEqual("[200"u8) && b == '~') _mode = Mode.Paste;
                    else if (prefix.SequenceEqual("["u8) && b == 'M')
                    {
                        _mode = Mode.Mouse;
                        _left = 3;
                    }
                    else return Cancel();
                }
                else if (_length < _prefix.Length) _prefix[_length++] = b;
                break;
            case Mode.ControlString:
                if (b == 7 || (_escaped && b == '\\')) return Cancel();
                _escaped = b == 27;
                break;
            case Mode.Mouse:
                if (--_left == 0) return Cancel();
                break;
            case Mode.Paste:
                _left = b == PasteEnd[_left] ? _left + 1 : b == 27 ? 1 : 0;
                if (_left == PasteEnd.Length) return Cancel();
                break;
        }
        return null;
    }
}
