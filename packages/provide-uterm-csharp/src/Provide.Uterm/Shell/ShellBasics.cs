//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;

namespace Provide.Uterm.Shell;

/// <summary>
/// Ushell keystroke line buffer. Port of packages/provide-uterm-go/shell/linebuffer.go.
/// Callers Feed keystrokes then drain <see cref="TakeEcho"/> and <see cref="TakeCompleted"/>.
/// </summary>
public sealed class LineBuffer
{
    /// <summary>What Ctrl+C completes, whatever was typed before it.</summary>
    internal const string CtrlC = "\x03";

    /// <summary>The line by its characters, of which some take two places in a string.</summary>
    private readonly List<string> _buf = [];
    private readonly StringBuilder _echo = new();
    private readonly List<string> _completed = new();
    public int MaxLength { get; set; } = 4096;

    /// <summary>Current uncommitted line (no echo side effects).</summary>
    public string Text => string.Concat(_buf);

    /// <summary>Alias for <see cref="Text"/> (Go CurrentLine).</summary>
    public string CurrentLine() => Text;

    /// <summary>How many characters the line has.</summary>
    internal int Length => _buf.Count;

    /// <summary>
    /// Process a keystroke chunk. Does not return a line — use
    /// <see cref="TakeCompleted"/> / <see cref="TakeEcho"/>.
    /// </summary>
    public void Feed(string chunk)
    {
        var i = 0;
        while (i < chunk.Length)
        {
            var ch = chunk[i];
            if (ch is '\r' or '\n')
            {
                if (ch == '\r' && i + 1 < chunk.Length && chunk[i + 1] == '\n')
                {
                    i++;
                }

                _echo.Append("\r\n");
                _completed.Add(Text);
                _buf.Clear();
                i++;
                continue;
            }

            if (ch is '\x7f' or '\x08')
            {
                if (_buf.Count > 0)
                {
                    _buf.RemoveAt(_buf.Count - 1);
                    _echo.Append("\x08 \x08");
                }

                i++;
                continue;
            }

            if (ch == '\x03')
            {
                _buf.Clear();
                _echo.Append("^C\r\n");
                _completed.Add(CtrlC);
                i++;
                continue;
            }

            if (ch == '\x04')
            {
                _echo.Append("\r\n");
                if (_buf.Count > 0)
                {
                    _completed.Add(Text);
                }
                else
                {
                    _completed.Add("\x04");
                }

                _buf.Clear();
                i++;
                continue;
            }

            if (ch == '\x1b')
            {
                i = ConsumeEscape(chunk, i);
                continue;
            }

            if (ch >= ' ' || ch == '\t')
            {
                var character = chunk.Substring(i, i + 1 < chunk.Length && char.IsSurrogatePair(ch, chunk[i + 1]) ? 2 : 1);
                i += character.Length - 1;
                if (_buf.Count < MaxLength)
                {
                    _buf.Add(character);
                    _echo.Append(character);
                }
            }

            i++;
        }
    }

    public string TakeEcho()
    {
        var s = _echo.ToString();
        _echo.Clear();
        return s;
    }

    public IReadOnlyList<string> TakeCompleted()
    {
        var lines = _completed.ToList();
        _completed.Clear();
        return lines;
    }

    public void Clear()
    {
        _buf.Clear();
        _echo.Clear();
    }

    private static int ConsumeEscape(string s, int i)
    {
        var j = i + 1;
        if (j < s.Length && s[j] == '[')
        {
            j++;
            while (j < s.Length && s[j] < 0x40)
            {
                j++;
            }

            if (j < s.Length && s[j] is >= (char)0x40 and <= (char)0x7e)
            {
                j++;
            }

            return j;
        }

        if (j < s.Length && s[j] == 'O')
        {
            j++;
            if (j < s.Length)
            {
                j++;
            }

            return j;
        }

        return j;
    }
}
