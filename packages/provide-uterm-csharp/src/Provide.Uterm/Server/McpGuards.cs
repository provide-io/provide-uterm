//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Provide.Uterm.Client;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Server;

/// <summary>
/// Checks what a model passes to an MCP tool before anything is sent, and shapes
/// the snapshot a tool returns. Port of <c>provide.uterm.ai.server_validators</c>
/// and <c>provide.uterm.ai.patterns</c>.
/// </summary>
internal static partial class McpGuards
{
    /// <summary>The longest regular expression the server accepts.</summary>
    internal const int MaxPatternLength = 200;

    [GeneratedRegex(@"\\[1-9][0-9]?[+*{]")]
    private static partial Regex QuantifiedBackreference();

    [GeneratedRegex(@"^\\[1-9][0-9]?\z")]
    private static partial Regex Backreference();

    /// <summary>The refusal of the first id that is not one path segment, or null.</summary>
    internal static Dictionary<string, object?>? RejectBadIds(params (string Value, string Kind)[] ids)
    {
        foreach (var (value, kind) in ids)
        {
            if (!HijackClient.IsSafeId(value))
            {
                return Refusal("invalid_id", $"invalid {kind}: {PyText.PyRepr(value)}");
            }
        }

        return null;
    }

    /// <summary>
    /// The refusal of a pattern that is too long, could backtrack forever, or does
    /// not compile; null for one that may be used, or for none.
    /// </summary>
    internal static Dictionary<string, object?>? RejectBadPattern(string? pattern)
    {
        if (pattern is null)
        {
            return null;
        }

        // Counted in code points, as the server counts them.
        if (pattern.EnumerateRunes().Count() > MaxPatternLength)
        {
            return Refusal("invalid_pattern", $"pattern too long (max {MaxPatternLength} chars)");
        }

        if (HasCatastrophicConstruct(pattern))
        {
            return Refusal(
                "invalid_pattern",
                "pattern rejected: catastrophic-backtracking construct (nested quantifier or quantified backreference)");
        }

        try
        {
            _ = new Regex(pattern);
            return null;
        }
        catch (ArgumentException ex)
        {
            return Refusal("invalid_pattern", "invalid pattern: " + ex.Message);
        }
    }

    /// <summary>
    /// Whether the pattern holds a quantified group whose body is itself quantified,
    /// or a quantified backreference. A denylist of the classic shapes, not a proof
    /// that matching is linear.
    /// </summary>
    internal static bool HasCatastrophicConstruct(string pattern)
    {
        if (QuantifiedBackreference().IsMatch(pattern))
        {
            return true;
        }

        var opened = new Stack<int>();
        for (var i = 0; i < pattern.Length; i++)
        {
            switch (pattern[i])
            {
                case '\\':
                    i++; // the escaped character is a literal
                    break;
                case '(':
                    opened.Push(i);
                    break;
                case ')' when opened.TryPop(out var start):
                    if (i + 1 < pattern.Length && pattern[i + 1] is '+' or '*' or '{'
                        && IsRepeatedUnit(pattern[(start + 1)..i]))
                    {
                        return true;
                    }

                    break;
            }
        }

        return false;
    }

    private static bool IsRepeatedUnit(string body) =>
        Backreference().IsMatch(body)
        || body switch
        {
            // Lazy: the quantifier is the character before the question mark.
            [.., '+' or '*' or '}', '?'] => true,
            [.., '\\', '+' or '*' or '}'] => false,
            [.., '+' or '*' or '}'] => true,
            _ => false,
        };

    /// <summary>
    /// A snapshot as asked for: <c>raw</c> as it stands, <c>text</c> for the plain
    /// screen alone, anything else for the plain screen and its layout. A positive
    /// <paramref name="tailLines"/> keeps only that many lines from the end.
    /// </summary>
    internal static Dictionary<string, object?> CleanSnapshot(
        IReadOnlyDictionary<string, object?> snapshot, string output, int? tailLines)
    {
        var screen = snapshot.GetValueOrDefault("screen") as string ?? "";
        if (output == "raw")
        {
            var trimmed = TrimTail(screen, tailLines);
            var raw = new Dictionary<string, object?>(snapshot);
            if (trimmed != screen)
            {
                raw["screen"] = trimmed;
            }

            return raw;
        }

        var cleaned = new Dictionary<string, object?>
        {
            ["screen"] = TrimTail(ScreenNormalize.StripAnsi(screen), tailLines),
        };
        if (output != "text")
        {
            foreach (var key in new[] { "cursor", "cols", "rows" })
            {
                if (snapshot.TryGetValue(key, out var value))
                {
                    cleaned[key] = value;
                }
            }
        }

        return cleaned;
    }

    private static string TrimTail(string screen, int? tailLines)
    {
        if (tailLines is not > 0)
        {
            return screen;
        }

        var lines = PyText.PySplitLines(screen);
        return lines.Count > tailLines ? string.Join('\n', lines.TakeLast(tailLines.Value)) : screen;
    }

    private static Dictionary<string, object?> Refusal(string error, string detail) =>
        new() { ["success"] = false, ["error"] = error, ["detail"] = detail };
}
