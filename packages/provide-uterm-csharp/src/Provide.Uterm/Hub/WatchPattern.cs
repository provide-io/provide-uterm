//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Hub;

/// <summary>
/// Compiles the pattern an event watch filters by. Port of the reference's
/// <c>_compile_pattern</c>: a pattern that could backtrack forever is refused,
/// since whoever may watch a session would otherwise choose how long the server
/// spends on each of its events.
/// </summary>
internal static class WatchPattern
{
    public const int DefaultMaxLength = 512;

    /// <summary>The compiled pattern, or null for none.</summary>
    /// <exception cref="ArgumentException">The pattern is too long, unsafe, or not a regular expression.</exception>
    public static Regex? Compile(string? pattern, int maxLength)
    {
        if (string.IsNullOrEmpty(pattern))
        {
            return null;
        }

        if (pattern.Length > maxLength)
        {
            throw new ArgumentException($"pattern longer than {maxLength}");
        }

        RefuseUnsafe(pattern);
        return new Regex(pattern, RegexOptions.Compiled | RegexOptions.CultureInvariant, TimeSpan.FromSeconds(1));
    }

    /// <summary>What a group holds that makes repeating it unsafe.</summary>
    private record struct Group(bool Quantifier, bool Alternation);

    /// <summary>Refuse a repeated group that itself repeats something or offers alternatives.</summary>
    /// <exception cref="ArgumentException">It holds one.</exception>
    internal static void RefuseUnsafe(string pattern)
    {
        var open = new Stack<Group>();
        Group? justClosed = null;
        var inClass = false;
        for (var i = 0; i < pattern.Length; i++)
        {
            var c = pattern[i];
            if (c == '\\')
            {
                justClosed = null;
                i++;
            }
            else if (inClass)
            {
                inClass = c != ']';
            }
            else if (c == '[')
            {
                justClosed = null;
                inClass = true;
            }
            else if (c == '(')
            {
                justClosed = null;
                open.Push(default);
                i = SkipGroupPrefix(pattern, i);
            }
            else if (c == ')' && open.TryPop(out var closed))
            {
                justClosed = closed;
                Mark(open, closed);
            }
            else if (c == '|')
            {
                justClosed = null;
                Mark(open, new Group(false, true));
            }
            else if (c is '+' or '*' || (c == '{' && IsCount(pattern, i)))
            {
                if (justClosed is { Quantifier: true })
                {
                    throw new ArgumentException("unsafe watch pattern: nested quantified groups are not allowed");
                }

                if (justClosed is { Alternation: true })
                {
                    throw new ArgumentException("unsafe watch pattern: quantified groups containing alternation are not allowed");
                }

                justClosed = null;
                Mark(open, new Group(true, false));
                i = c == '{' ? pattern.IndexOf('}', i) : i;
            }
            else
            {
                justClosed = null;
            }
        }
    }

    /// <summary>Add what was seen to the innermost open group, if there is one.</summary>
    private static void Mark(Stack<Group> open, Group seen)
    {
        if (open.TryPop(out var group))
        {
            open.Push(new Group(group.Quantifier || seen.Quantifier, group.Alternation || seen.Alternation));
        }
    }

    /// <summary>The index of the last character of <c>(</c>, <c>(?:</c>, <c>(?&lt;=</c> and the like.</summary>
    private static int SkipGroupPrefix(string pattern, int i)
    {
        var rest = pattern.AsSpan(i + 1);
        return i + (rest.StartsWith("?<=") || rest.StartsWith("?<!") ? 3
            : rest.StartsWith("?:") || rest.StartsWith("?=") || rest.StartsWith("?!") ? 2
            : rest.StartsWith("?") ? 1
            : 0);
    }

    /// <summary>
    /// Whether the brace at <paramref name="start"/> opens <c>{n}</c>, <c>{n,}</c>
    /// or <c>{n,m}</c>, in digits of any script as the reference counts them.
    /// </summary>
    private static bool IsCount(string pattern, int start)
    {
        var end = pattern.IndexOf('}', start);
        if (end < 0)
        {
            return false;
        }

        var bounds = pattern[(start + 1)..end].Split(',', 2);
        return AllDigits(bounds[0]) && (bounds.Length == 1 || bounds[1].Length == 0 || AllDigits(bounds[1]));
    }

    private static bool AllDigits(string text) =>
        text.Length > 0 && text.All(c => CharUnicodeInfo.GetDigitValue(c) >= 0);
}
