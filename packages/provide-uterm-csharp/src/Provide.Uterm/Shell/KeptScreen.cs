//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;

namespace Provide.Uterm.Shell;

/// <summary>
/// What a shell showed so far, for whoever comes late: the output since the screen was last
/// empty, without what nobody can see any more. The shell does not know how large anybody's
/// terminal is. So the output itself is kept: written to an empty terminal it gives the
/// screen that the others have.
/// </summary>
internal sealed partial class KeptScreen
{
    /// <summary>How many lines are kept: as many as the tallest terminal is expected to show.</summary>
    internal const int MaxLines = 100;

    /// <summary>
    /// The most that is kept, in characters. In a frame each takes six bytes at most
    /// (<c>\u001b</c>), and the hub takes no message of more than 1 MiB.
    /// </summary>
    internal const int MaxCharacters = 160 * 1024;

    private const string Home = "\x1b[H";

    [GeneratedRegex(@"\x1b\[[0-9;]*m")]
    private static partial Regex Color();

    [GeneratedRegex(@"\x1b\[[0-9;]*[Hf]", RegexOptions.RightToLeft)]
    private static partial Regex LastPosition();

    /// <summary>Where the last output begins if it was a picture, and that without its colors.</summary>
    private (int At, string Shape)? _picture;

    internal string Text { get; private set; } = "";

    /// <summary>Take what was just shown.</summary>
    internal void Add(string output)
    {
        var cleared = output.LastIndexOf(ShellOutput.ClearScreen, StringComparison.Ordinal);
        var (before, shown) = cleared < 0 ? (Text, output) : ("", output[cleared..]);
        var at = before.Length;
        var shape = shown.StartsWith(Home, StringComparison.Ordinal) ? Color().Replace(shown, "") : null;
        // A moving picture: each frame covers the one before it.
        if (shape is not null && _picture is { } last && last.Shape == shape) at = last.At;
        var whole = before[..at] + shown;
        Text = StillSeen(whole);
        _picture = shape is not null && Text.Length == whole.Length ? (at, shape) : null;
    }

    /// <summary>The text without the lines that scrolled away, and without the first of what is too much.</summary>
    private static string StillSeen(string text)
    {
        var from = WhereTheLastBegin(text, MaxCharacters);
        if (from > 0)
        {
            var line = text.IndexOf('\n', from - 1);
            text = text[(line < 0 ? from : line + 1)..];
        }

        // Only from the last place that was gone to: what comes after it may lie over what was before.
        var position = LastPosition().Match(text);
        var start = position.Success ? position.Index + position.Length : 0;
        var end = text.Length;
        for (var lines = 0; lines <= MaxLines; lines++)
        {
            end = end <= start ? -1 : text.LastIndexOf('\n', end - 1, end - start);
            if (end < 0) return text;
        }

        return text[(end + 1)..];
    }

    /// <summary>Where the last so many characters begin, of which none is cut in two.</summary>
    private static int WhereTheLastBegin(string text, int characters)
    {
        if (text.Length <= characters) return 0;
        var at = text.Length;
        for (; characters > 0 && at > 0; characters--) at -= at > 1 && char.IsSurrogatePair(text[at - 2], text[at - 1]) ? 2 : 1;
        return at;
    }
}
