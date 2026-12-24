//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;

namespace Provide.Uterm.Screen;

public sealed class MenuOption
{
    public string Key { get; set; } = "";
    public string Description { get; set; } = "";
}

public sealed class NumberedItem
{
    public string Number { get; set; } = "";
    public string Description { get; set; } = "";
}

public static class Extract
{
    public static IReadOnlyList<MenuOption> ExtractMenuOptions(string screen, string pattern = "")
    {
        if (pattern.Length == 0)
        {
            return ExtractMenuOptionsDefault(screen);
        }

        var options = new List<MenuOption>();
        try
        {
            var re = new Regex(pattern);
            foreach (Match m in re.Matches(screen))
            {
                if (m.Groups.Count < 3)
                {
                    continue;
                }

                var description = PyText.PyStrip(m.Groups[2].Value);
                if (description.Length != 0)
                {
                    options.Add(new MenuOption { Key = m.Groups[1].Value, Description = description });
                }
            }
        }
        catch (ArgumentException)
        {
            // invalid pattern
        }

        return options;
    }

    // The pattern [<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$),
    // matched by hand. Backtracking literally is cubic in a whitespace run
    // followed by a line that never satisfies the lookahead, so MenuScan answers
    // "where would the description end" for each start in constant time. The runs
    // scanned for different openers never overlap, so the whole scan is linear.
    private static List<MenuOption> ExtractMenuOptionsDefault(string screen)
    {
        var options = new List<MenuOption>();
        var rs = screen.EnumerateRunes().Select(r => r.Value).ToArray();
        var n = rs.Length;
        MenuScan? scan = null;
        for (var i = 0; i < n;)
        {
            if (!IsMenuOpener(rs[i]) || i + 2 >= n || !IsMenuKey(rs[i + 1]) || !IsMenuCloser(rs[i + 2]))
            {
                i++;
                continue;
            }

            scan ??= new MenuScan(rs);
            var wsStart = i + 3;
            var descStart = wsStart;
            while (descStart < n && PyText.IsPySpace(rs[descStart]))
            {
                descStart++;
            }

            // \s+ gives its whitespace back one rune at a time, down to one.
            var end = -1;
            while (descStart > wsStart && !scan.TryDescriptionEnd(descStart, out end))
            {
                descStart--;
            }

            if (descStart <= wsStart)
            {
                i++;
                continue;
            }

            var description = PyText.PyStrip(
                string.Concat(rs[descStart..end].Select(r => char.ConvertFromUtf32(r))));
            if (description.Length != 0)
            {
                options.Add(new MenuOption { Key = char.ConvertFromUtf32(rs[i + 1]), Description = description });
            }

            i = end;
        }

        return options;
    }

    /// <summary>For every rune index, the two answers a description match needs.</summary>
    private sealed class MenuScan
    {
        // The first index at or after p whose rune the description class excludes
        // (an opener or '\n'), or the text length.
        private readonly int[] _descLimit;

        // The first index at or after p where (?=\s*[<\[\(]|$) holds.
        private readonly int[] _lookahead;

        internal MenuScan(int[] rs)
        {
            var n = rs.Length;
            _descLimit = new int[n + 1];
            _lookahead = new int[n + 1];
            _descLimit[n] = _lookahead[n] = n;
            var openerFollows = false; // the first non-space rune at or after p is an opener
            for (var p = n - 1; p >= 0; p--)
            {
                var r = rs[p];
                _descLimit[p] = IsMenuOpener(r) || r == '\n' ? p : _descLimit[p + 1];
                openerFollows = PyText.IsPySpace(r) ? openerFollows : IsMenuOpener(r);

                // Python's non-multiline $ also holds just before a final '\n'.
                _lookahead[p] = openerFollows || (p == n - 1 && r == '\n') ? p : _lookahead[p + 1];
            }
        }

        // A description is the shortest non-empty run from start that the class
        // allows and the lookahead accepts.
        internal bool TryDescriptionEnd(int start, out int end)
        {
            end = start + 1 < _lookahead.Length ? _lookahead[start + 1] : int.MaxValue;
            return end <= _descLimit[start];
        }
    }

    private static bool IsMenuOpener(int r) => r is '<' or '[' or '(';
    private static bool IsMenuCloser(int r) => r is '>' or ']' or ')';
    private static bool IsMenuKey(int r) => (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9');

    public static IReadOnlyList<NumberedItem> ExtractNumberedList(string screen, string pattern = "")
    {
        var items = new List<NumberedItem>();
        if (pattern.Length == 0)
        {
            foreach (var line in PyText.PySplitLines(screen))
            {
                if (!MatchNumberedLine(line, out var number, out var rawDesc))
                {
                    continue;
                }

                var description = PyText.PyStrip(rawDesc);
                if (description.Length != 0)
                {
                    items.Add(new NumberedItem { Number = number, Description = description });
                }
            }

            return items;
        }

        try
        {
            var re = new Regex(pattern);
            foreach (var line in PyText.PySplitLines(screen))
            {
                var m = re.Match(line);
                if (!m.Success || m.Groups.Count < 3)
                {
                    continue;
                }

                var description = PyText.PyStrip(m.Groups[2].Value);
                if (description.Length != 0)
                {
                    items.Add(new NumberedItem { Number = m.Groups[1].Value, Description = description });
                }
            }
        }
        catch (ArgumentException)
        {
        }

        return items;
    }

    private static bool MatchNumberedLine(string line, out string number, out string rawDesc)
    {
        number = "";
        rawDesc = "";
        var rs = line.EnumerateRunes().Select(r => r.Value).ToList();
        var n = rs.Count;
        var i = 0;
        while (i < n && PyText.IsPySpace(rs[i]))
        {
            i++;
        }

        var digStart = i;
        while (i < n && PyText.IsPyDigit(rs[i]))
        {
            i++;
        }

        if (i == digStart || i >= n || (rs[i] != '.' && rs[i] != ')'))
        {
            return false;
        }

        number = string.Concat(rs.Skip(digStart).Take(i - digStart).Select(r => char.ConvertFromUtf32(r)));
        var restStart = i + 1;
        var w = restStart;
        while (w < n && PyText.IsPySpace(rs[w]))
        {
            w++;
        }

        if (w == restStart)
        {
            return false;
        }

        if (w < n)
        {
            rawDesc = string.Concat(rs.Skip(w).Select(r => char.ConvertFromUtf32(r)));
            return true;
        }

        if (w - restStart < 2)
        {
            return false;
        }

        rawDesc = char.ConvertFromUtf32(rs[n - 1]);
        return true;
    }

    public static Dictionary<string, string> ExtractKeyValuePairs(string screen, IReadOnlyDictionary<string, string> patterns)
    {
        var data = new Dictionary<string, string>();
        foreach (var (field, pat) in patterns)
        {
            try
            {
                var re = new Regex("(?i)" + pat);
                var m = re.Match(screen);
                if (m.Success && m.Groups.Count >= 2)
                {
                    data[field] = m.Groups[1].Value;
                }
            }
            catch (ArgumentException)
            {
            }
        }

        return data;
    }
}
