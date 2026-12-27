//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Colors;

namespace Provide.Uterm.Gateway;

/// <summary>
/// Takes the telnet protocol out of what a client sends, and learns from it which terminal is
/// there: by TTYPE (RFC 1091) and NEW-ENVIRON (RFC 1572). For one connection. Port of
/// <c>gateway/_iac_negotiate.py</c>.
/// </summary>
internal sealed class IacNegotiator
{
    private const byte Iac = 255;
    private const byte Dont = 254;
    private const byte Do = 253;
    private const byte Will = 251;
    private const byte Sb = 250;
    private const byte Ip = 244;
    private const byte Break = 243;
    private const byte Se = 240;
    private const byte Eof = 236;

    private const byte TerminalType = 24;
    private const byte NewEnviron = 39;

    private const byte Is = 0;
    private const byte SendIt = 1;
    private const byte Var = 0;
    private const byte Value = 1;
    private const byte Escape = 2;
    private const byte UserVar = 3;

    private const int MostOfAnAnswer = 4096;

    private readonly List<byte> _answer = [];
    private byte? _answering;
    private bool _isTooLong;
    private byte[] _unfinished = [];
    private bool _hasType;
    private bool _hasEnvironment;

    /// <summary>What the client calls its terminal, in lower case.</summary>
    internal string Term { get; private set; } = "";

    internal Dictionary<string, string> Environment { get; private set; } = [];

    /// <summary>Whether it has answered all that <see cref="Questions"/> asks.</summary>
    internal bool IsDone => _hasType && _hasEnvironment;

    /// <summary>What to send first.</summary>
    internal static byte[] Questions => [Iac, Do, TerminalType, Iac, Do, NewEnviron];

    /// <summary>The colours that the terminal shows, or null when nothing is known of them.</summary>
    internal ColorMode? Colors => ColorModes.OfTerminal(
        Term.Length > 0 ? Term : Environment.GetValueOrDefault("TERM", ""), Environment.GetValueOrDefault("COLORTERM", ""));

    /// <summary>Take in what the client sent: what to answer it, and what of it was typed.</summary>
    internal (byte[] Reply, byte[] Typed) Feed(ReadOnlySpan<byte> sent)
    {
        byte[] data = [.. _unfinished, .. sent];
        _unfinished = [];
        var (reply, typed) = (new List<byte>(), new List<byte>());
        for (var at = 0; at < data.Length;)
        {
            var next = at + 1 < data.Length ? data[at + 1] : (byte?)null;
            // IAC can begin an escaped byte or the terminator of an answer.
            if (data[at] == Iac && next is null)
            {
                _unfinished = data[at..];
                break;
            }
            if (_answering is not null)
            {
                if (data[at] == Iac && next == Se) FinishAnswer();
                else Keep(data[at]);
                at += data[at] == Iac && next is Se or Iac ? 2 : 1;
                continue;
            }

            if (data[at] != Iac)
            {
                typed.Add(data[at++]);
                continue;
            }

            if (next is >= Sb and <= Dont && at + 2 == data.Length)
            {
                // The rest of the command is still to come.
                _unfinished = data[at..];
                break;
            }

            if (next == Iac) typed.Add(Iac);
            if (next == Sb)
            {
                (_answering, _isTooLong) = (data[at + 2], false);
                _answer.Clear();
            }

            if (next == Will && data[at + 2] is TerminalType or NewEnviron) reply.AddRange([Iac, Sb, data[at + 2], SendIt, Iac, Se]);
            at += next is >= Sb and <= Dont ? 3 : 2;
        }

        return ([.. reply], [.. typed]);
    }

    /// <summary>One that never ends is not kept for ever, and does not become something typed either.</summary>
    private void Keep(byte one)
    {
        if (_answer.Count < MostOfAnAnswer) _answer.Add(one);
        else _isTooLong = true;
    }

    private void FinishAnswer()
    {
        var option = _answering;
        _answering = null;
        if (_isTooLong) return;
        byte[] answer = [.. _answer];
        if (option == TerminalType)
        {
            Term = answer is [Is, ..] ? Encoding.Latin1.GetString(answer[1..]).Trim().ToLowerInvariant() : "";
            _hasType = true;
        }
        else if (option == NewEnviron)
        {
            Environment = ReadEnvironment(answer);
            _hasEnvironment = true;
        }
    }

    /// <summary>A mark, a name, a mark and a value, again and again. What is no such thing ends it.</summary>
    private static Dictionary<string, string> ReadEnvironment(byte[] answer)
    {
        var read = new Dictionary<string, string>(StringComparer.Ordinal);
        if (answer is not [Is, ..]) return read;
        var at = 1;
        while (at < answer.Length && answer[at] is Var or UserVar)
        {
            at++;
            var name = TextUntil(answer, ref at, Var, Value, UserVar).Trim();
            var value = "";
            if (at < answer.Length && answer[at] == Value)
            {
                at++;
                value = TextUntil(answer, ref at, Var, UserVar);
            }

            if (name.Length > 0) read[name] = value;
        }

        return read;
    }

    private static string TextUntil(byte[] answer, ref int at, params ReadOnlySpan<byte> marks)
    {
        var text = new List<byte>();
        for (; at < answer.Length && !marks.Contains(answer[at]); at++)
        {
            if (answer[at] == Escape && at + 1 < answer.Length) at++;
            text.Add(answer[at]);
        }

        return Encoding.Latin1.GetString([.. text]);
    }

    /// <summary>
    /// What was typed, of a client that is asked nothing. An interrupt or a break is Ctrl-C,
    /// and the end of the file is Ctrl-D.
    /// </summary>
    internal static byte[] Strip(ReadOnlySpan<byte> sent)
    {
        var typed = new List<byte>();
        for (var at = 0; at < sent.Length;)
        {
            if (sent[at] != Iac)
            {
                typed.Add(sent[at++]);
                continue;
            }

            if (at + 1 == sent.Length) break;
            var command = sent[at + 1];
            if (command == Sb)
            {
                var end = sent[(at + 2)..].IndexOf([Iac, Se]);
                if (end < 0) break;
                at += 2 + end + 2;
                continue;
            }

            if (command == Iac) typed.Add(Iac);
            else if (command is Ip or Break) typed.Add(3);
            else if (command == Eof) typed.Add(4);
            at += command is >= Will and <= Dont ? 3 : 2;
        }

        return [.. typed];
    }
}
