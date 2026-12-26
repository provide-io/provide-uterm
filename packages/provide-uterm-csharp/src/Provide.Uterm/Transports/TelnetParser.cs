//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Filters;

namespace Provide.Uterm.Transports;

/// <summary>
/// What the other side of a telnet connection asked for (RFC 854): <c>DO</c>, <c>DONT</c>,
/// <c>WILL</c> or <c>WONT</c> with an option, or <c>SB</c> with the option it is about and the rest.
/// </summary>
internal sealed record TelnetEvent(byte Command, byte Option, byte[] Body)
{
    internal bool IsSubnegotiation => Command == InputFilters.Sb;
}

/// <summary>Tells text from commands in what comes over a telnet connection.</summary>
internal static class TelnetParser
{
    /// <summary>
    /// Read as far as it is whole. What is left over, from <c>Consumed</c> on, is the
    /// beginning of a command whose end may come next; when nothing comes any more, which
    /// <paramref name="isFinal"/> says, it is text.
    /// </summary>
    internal static (byte[] Text, List<TelnetEvent> Events, int Consumed) Parse(ReadOnlySpan<byte> data, bool isFinal = false)
    {
        var text = new List<byte>(data.Length);
        var events = new List<TelnetEvent>();
        var at = 0;
        while (at < data.Length)
        {
            var length = data[at] == InputFilters.Iac ? CommandLength(data[at..]) : 1;
            if (length == 0)
            {
                if (!isFinal) break;
                text.AddRange(data[at..]);
                at = data.Length;
                break;
            }

            var one = data.Slice(at, length);
            at += length;
            if (length == 1 || one[1] == InputFilters.Iac)
            {
                text.Add(one[0]);
            }
            else if (one[1] == InputFilters.Sb)
            {
                var about = one[2..^2];
                events.Add(about.IsEmpty ? new(InputFilters.Sb, 0, []) : new(InputFilters.Sb, about[0], about[1..].ToArray()));
            }
            else if (length == 3)
            {
                events.Add(new(one[1], one[2], []));
            }
        }

        return ([.. text], events, at);
    }

    /// <summary>How long the command is that begins here, or 0 while its end is not there.</summary>
    private static int CommandLength(ReadOnlySpan<byte> data)
    {
        if (data.Length < 2) return 0;
        switch (data[1])
        {
            case InputFilters.Do or InputFilters.Dont or InputFilters.Will or InputFilters.Wont:
                return data.Length < 3 ? 0 : 3;
            case InputFilters.Sb:
                var end = data[2..].IndexOf([InputFilters.Iac, InputFilters.Se]);
                return end < 0 ? 0 : end + 4;
            default:
                return 2;
        }
    }

    /// <summary>Text as it is sent: a byte that would begin a command is doubled.</summary>
    internal static byte[] Escape(ReadOnlySpan<byte> text)
    {
        var escaped = new List<byte>(text.Length);
        foreach (var one in text)
        {
            escaped.Add(one);
            if (one == InputFilters.Iac) escaped.Add(one);
        }

        return [.. escaped];
    }
}
