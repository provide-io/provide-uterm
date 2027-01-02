//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//


using System.Globalization;
using System.Text;
using Provide.Uterm.Vt;

namespace Provide.Uterm.Emulator;

/// <summary>
/// A persistent worker is the terminal of record. Consume requests here so neither
/// a local attach nor a hub viewer answers the same request a second time.
/// </summary>
internal sealed class WorkerProtocol(Vt.Screen screen, VtStream stream, string? foreground, string? background)
{
    private enum State { Text, Escape, Intermediate, String, Osc, OscEscape, Csi }
    private State _state;
    private readonly StringBuilder _body = new();
    private readonly Stack<int> _keyboard = new();
    private bool _overflow;
    private int? _flags;
    private int? _modify;
    private readonly string? _foreground = ColorReply(10, foreground);
    private readonly string? _background = ColorReply(11, background);
    private const int MaxCsi = 256;
    private const int MaxOsc = 8192;

    internal string Modes =>
        (_flags is { } flags ? $"\x1b[={flags}u" : "") +
        (_modify is { } modify ? $"\x1b[>4;{modify}m" : "");

    internal void Reset()
    {
        Begin(State.Text);
        _flags = _modify = null;
        _keyboard.Clear();
    }

    private void Begin(State state)
    {
        _state = state;
        _body.Clear();
        _overflow = false;
    }

    private void Append(char value, int limit)
    {
        if (_body.Length < limit) _body.Append(value);
        else _overflow = true;
    }

    internal string Feed(string text)
    {
        var output = new StringBuilder(text.Length);
        var plain = new StringBuilder();
        void Flush()
        {
            if (plain.Length == 0) return;
            stream.Feed(plain.ToString());
            output.Append(plain);
            plain.Clear();
        }

        foreach (var ch in text)
        {
            if (_state == State.Text && ch is not ('\x1b' or >= '\u0080' and <= '\u009f'))
            {
                plain.Append(ch);
                continue;
            }
            Flush();
            if (ch is '\x18' or '\x1a' or '\u009c')
            {
                if (ch == '\u009c' && _state == State.Osc) Osc(output);
                Begin(State.Text);
                continue;
            }
            if (ch == '\x1b')
            {
                if (_state == State.Osc) _state = State.OscEscape;
                else Begin(State.Escape);
                continue;
            }
            switch (_state)
            {
                case State.Text:
                    Begin(ch switch
                    {
                        '\u009b' => State.Csi,
                        '\u009d' => State.Osc,
                        '\u0090' or '\u0098' or '\u009e' or '\u009f' => State.String,
                        _ => State.Text,
                    });
                    break;
                case State.String:
                    break; // Discard without accumulating payload, including unterminated strings.
                case State.Osc:
                    if (ch == '\a')
                    {
                        Osc(output);
                        Begin(State.Text);
                    }
                    else Append(ch, MaxOsc);
                    break;
                case State.OscEscape:
                    if (ch == '\\') Osc(output);
                    Begin(State.Escape);
                    goto case State.Escape;
                case State.Escape:
                    switch (ch)
                    {
                        case '[': Begin(State.Csi); break;
                        case ']': Begin(State.Osc); break;
                        case 'P' or '_' or '^' or 'X': Begin(State.String); break;
                        case >= ' ' and <= '/':
                            Begin(State.Intermediate);
                            Append(ch, MaxCsi);
                            break;
                        default:
                            if (ch == 'c') Reset();
                            if (ch is not ('\\' or 'Z') && ch is >= '0' and <= '~')
                                plain.Append('\x1b').Append(ch);
                            Begin(State.Text);
                            break;
                    }
                    break;
                case State.Intermediate:
                    if (ch is >= ' ' and <= '/') Append(ch, MaxCsi);
                    else
                    {
                        if (_body.Length == 1 && _body[0] is '(' or ')' or '#' or '%' && ch is >= '0' and <= '~')
                            plain.Append('\x1b').Append(_body).Append(ch);
                        Begin(State.Text);
                    }
                    break;
                case State.Csi:
                    if (ch is >= '@' and <= '~')
                    {
                        if (!_overflow) Csi(_body.ToString(), ch, output, plain);
                        Begin(State.Text);
                    }
                    else if (ch is >= ' ' and <= '?') Append(ch, MaxCsi);
                    else _overflow = true;
                    break;
            }
        }
        Flush();
        return output.ToString();
    }

    private static string? ColorReply(int slot, string? color)
    {
        if (color is null) return null;
        if (color.Length != 7 || color[0] != '#' || color.AsSpan(1).ContainsAnyExcept("0123456789abcdefABCDEF"))
            throw new ArgumentException("worker colour must have the form #RRGGBB");
        var value = color.ToLowerInvariant();
        string Channel(int offset) => string.Concat(value.AsSpan(offset, 2), value.AsSpan(offset, 2));
        return $"\x1b]{slot};rgb:{Channel(1)}/{Channel(3)}/{Channel(5)}\x1b\\";
    }

    private void Osc(StringBuilder output)
    {
        if (_overflow || _body.Length == 0 || !char.IsAsciiDigit(_body[0])) return;
        var body = _body.ToString();
        if (body is "10;?" or "11;?")
        {
            if ((body == "10;?" ? _foreground : _background) is { } reply)
                screen.WriteProcessInput?.Invoke(reply);
            return;
        }
        if (body.AsSpan().TrimStart('0').StartsWith("8;", StringComparison.Ordinal) || body.Contains(";?", StringComparison.Ordinal)
            || body.Any(char.IsControl)) return;
        var sequence = $"\x1b]{body}\x1b\\";
        stream.Feed(sequence);
        output.Append(sequence);
    }

    private void Csi(string body, char final, StringBuilder output, StringBuilder plain)
    {
        switch (final)
        {
            case 'c':
                if (body is "" or "0") screen.WriteProcessInput?.Invoke("\x1b[?1;0c");
                return;
            case 'n':
                if (body == "5") screen.WriteProcessInput?.Invoke("\x1b[0n");
                if (body is "6" or "?6")
                {
                    var y = screen.Cursor.Y + 1;
                    if (screen.HasMode(ModeCodes.Decom) && screen.TryGetMargins(out var margins)) y -= margins.Top;
                    var x = Math.Min(screen.Columns, screen.Cursor.X + 1);
                    screen.WriteProcessInput?.Invoke($"\x1b[{(body == "?6" ? "?" : "")}{y};{x}R");
                }
                return;
            case 'p' when body.StartsWith('?') && body.EndsWith('$'):
                if (int.TryParse(body.AsSpan(1, body.Length - 2), NumberStyles.None, CultureInfo.InvariantCulture, out var mode))
                {
                    var known = mode is 1 or 5 or 6 or 7 or 25 or 47 or 1000 or 1002 or 1003 or 1004
                        or 1005 or 1006 or 1015 or 1047 or 1049 or 2004;
                    var status = !known ? 0 : screen.HasMode(mode << 5) ? 1 : 2;
                    screen.WriteProcessInput?.Invoke($"\x1b[?{mode};{status}$y");
                }
                return;
            case 'u' when body == "?":
                screen.WriteProcessInput?.Invoke($"\x1b[?{_flags ?? 0}u");
                return;
            case 'u':
                Keyboard(body, output);
                return;
            case 'm' when body.StartsWith('>'):
                if (body is ">4" or ">4;0" or ">4;1" or ">4;2")
                {
                    _modify = body == ">4" ? 0 : body[^1] - '0';
                    output.Append($"\x1b[>4;{_modify}m");
                }
                return;
        }
        if (final == 'm' && body.Contains(':'))
        {
            if (NormalizeSgr(body) is not { } normalized) return;
            body = normalized;
        }
        var start = body.StartsWith('?') && final is 'h' or 'l' or 'J' or 'K' ? 1 : 0;
        for (var i = start; i < body.Length; i++)
            if (!char.IsAsciiDigit(body[i]) && body[i] != ';') return;
        if ("@ABCeDaEFGHfJKLMPXdghlmr".Contains(final))
            plain.Append("\x1b[").Append(body).Append(final);
    }

    // Colon subparameters belong to a single SGR attribute. Only translate
    // complete operands so a channel value cannot accidentally set a style.
    private static string? NormalizeSgr(string body)
    {
        var fields = body.Split(';');
        for (var i = 0; i < fields.Length; i++)
        {
            if (!fields[i].Contains(':')) continue;
            var parts = fields[i].Split(':');
            if (parts is ["4", "0"]) fields[i] = "24";
            else if (parts is ["4", "1" or "2" or "3" or "4" or "5"]) fields[i] = "4";
            else if (parts[0] is "38" or "48" or "58")
            {
                if (parts is [_, "2", "" or "0", _, _, _])
                    parts = [parts[0], "2", parts[3], parts[4], parts[5]];
                if (parts is not ([_, "5", _] or [_, "2", _, _, _])) return null;
                if (parts.Skip(2).Any(value => !byte.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out _)))
                    return null;
                fields[i] = string.Join(';', parts);
            }
            else return null;
        }
        return string.Join(';', fields);
    }

    private void Keyboard(string body, StringBuilder output)
    {
        if (body.Length == 0 || body[0] is not ('>' or '<' or '=')) return;
        var args = body[1..].Split(';');
        if (args.Length > 2) return;
        var value = 0;
        if (args[0].Length != 0 && !int.TryParse(args[0], NumberStyles.None, CultureInfo.InvariantCulture, out value))
            return;
        if (body[0] == '<')
        {
            if (args.Length != 1) return;
            var count = Math.Min(Math.Max(1, value), _keyboard.Count);
            while (count-- > 0) _flags = _keyboard.Pop();
            _flags ??= 0;
        }
        else
        {
            if (value > 31 || (args.Length > 1 && args[1] is not ("1" or "2" or "3"))) return;
            var previous = _flags ?? 0;
            if (body[0] == '>')
            {
                if (_keyboard.Count == 32) return;
                _keyboard.Push(previous);
            }
            _flags = (args.Length == 1 ? "1" : args[1]) switch
            {
                "2" => previous | value,
                "3" => previous & ~value,
                _ => value,
            };
        }
        output.Append($"\x1b[={_flags}u");
    }
}
