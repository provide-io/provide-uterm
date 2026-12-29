//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Bridge;

namespace Provide.Uterm.Detection;

/// <summary>
/// Prompt pattern detector. Port of packages/provide-uterm-go/detection public surface.
/// </summary>
public sealed class Detector
{
    private readonly List<CompiledPattern> _patterns = new();

    private sealed class CompiledPattern
    {
        public required string Id { get; init; }
        public required Regex Regex { get; init; }
        public Regex? NegativeRegex { get; init; }
        public string InputType { get; init; } = "multi_key";
        public string EolPattern { get; init; } = "";
        public Dictionary<string, object?> Pattern { get; init; } = new();
        public object? KvExtract { get; init; }
        public bool ExpectCursorAtEnd { get; init; }
    }

    internal static string RuleRegex(string text, string? mode)
    {
        if (mode is not ("contains" or "exact")) return text;
        const string special = @"()[]{}?*+-|^$\.&~#" + " \t\n\r\f\v";
        var pattern = new StringBuilder();
        if (mode == "exact") pattern.Append('^');
        foreach (var c in text)
        {
            if (special.Contains(c)) pattern.Append('\\');
            pattern.Append(c);
        }
        if (mode == "exact") pattern.Append('$');
        return pattern.ToString();
    }

    private static string? Expression(IReadOnlyDictionary<string, object?> pattern, string key)
    {
        if (pattern.TryGetValue(key + "regex", out var regex)) return regex as string;
        if (pattern.GetValueOrDefault(key + "match") is not IReadOnlyDictionary<string, object?> rule) return null;
        return RuleRegex(rule.GetValueOrDefault("pattern") as string ?? "", rule.GetValueOrDefault("match_mode") as string);
    }

    internal static (string Text, bool Inside) Region(string screen, long cursorY, int tail = 12)
    {
        if (screen.Length == 0) return ("", false);
        var lines = screen.Split('\n');
        var last = lines.Length - 1;
        while (last > 0 && string.IsNullOrWhiteSpace(lines[last])) last--;
        var first = Math.Max(0, last + 1 - Math.Max(1, tail));
        return (string.Join("\n", lines, first, last + 1 - first), cursorY >= first && cursorY <= last);
    }

    public void AddPattern(IReadOnlyDictionary<string, object?> pattern)
    {
        var id = pattern.GetValueOrDefault("id") as string ?? "";
        var regexStr = Expression(pattern, "") ?? "";
        if (id.Length == 0 || regexStr.Length == 0)
        {
            throw new ArgumentException("pattern requires id and regex");
        }

        Regex? neg = null;
        if (Expression(pattern, "negative_") is string nr && nr.Length > 0)
        {
            neg = new Regex(nr, RegexOptions.IgnoreCase | RegexOptions.CultureInvariant | RegexOptions.Multiline, TimeSpan.FromSeconds(1));
        }

        _patterns.Add(new CompiledPattern
        {
            Id = id,
            Regex = new Regex(regexStr, RegexOptions.Multiline, TimeSpan.FromSeconds(1)),
            NegativeRegex = neg,
            InputType = pattern.GetValueOrDefault("input_type") as string ?? "multi_key",
            EolPattern = pattern.GetValueOrDefault("eol_pattern") as string ?? @"[\r\n]+",
            Pattern = pattern is Dictionary<string, object?> d ? d : new Dictionary<string, object?>(pattern),
            KvExtract = pattern.GetValueOrDefault("kv_extract"),
            ExpectCursorAtEnd = pattern.GetValueOrDefault("expect_cursor_at_end") is not false,
        });
    }

    public PromptDetection? Detect(IReadOnlyDictionary<string, object?> snapshot)
    {
        var screen = snapshot.GetValueOrDefault("screen") as string ?? "";
        var cursorAtEnd = snapshot.GetValueOrDefault("cursor_at_end") is not false;
        var cursor = snapshot.GetValueOrDefault("cursor") as IReadOnlyDictionary<string, object?>;
        var y = cursor?.GetValueOrDefault("y");
        var (region, inside) = Region(screen, y is int row ? row : PyValue.Whole(y, 0));
        var match = region.Length == 0 ? null : Find(region, screen, cursorAtEnd, false);
        if (match is not null || inside || screen.Length == 0) return match;
        return Find(screen, screen, cursorAtEnd, PyValue.Truth(snapshot.GetValueOrDefault("has_trailing_space")));

        PromptDetection? Find(string text, string full, bool atEnd, bool trailing)
        {
            CompiledPattern? candidate = null;
            foreach (var pattern in _patterns)
            {
                if (pattern.ExpectCursorAtEnd && !atEnd && !trailing) continue;
                if (!pattern.Regex.IsMatch(text) || pattern.NegativeRegex?.IsMatch(full) == true) continue;
                if (!pattern.ExpectCursorAtEnd || atEnd) return Result(pattern);
                candidate ??= pattern;
            }
            return candidate is null ? null : Result(candidate);
        }

        PromptDetection Result(CompiledPattern p)
        {
            return new PromptDetection
            {
                PromptId = p.Id,
                InputType = p.InputType,
                KvData = PromptFields.Extract(screen, p.KvExtract) ?? [],
                Match = new PromptMatch
                {
                    PromptId = p.Id,
                    Pattern = p.Pattern,
                    InputType = p.InputType,
                    EolPattern = p.EolPattern,
                    KvExtract = p.KvExtract,
                },
                Buffer = new ScreenBuffer
                {
                    Text = screen,
                    Hash = snapshot.GetValueOrDefault("screen_hash") as string ?? "",
                },
            };
        }
    }
}
