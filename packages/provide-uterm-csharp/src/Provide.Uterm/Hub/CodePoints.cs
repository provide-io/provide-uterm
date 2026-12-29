//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Hub;

/// <summary>Text measured in code points, as Python measures it, and not in UTF-16 units.</summary>
internal static class CodePoints
{
    /// <summary>How many code points there are; half a pair is one of its own.</summary>
    internal static int Count(string text)
    {
        var count = 0;
        for (var i = 0; i < text.Length; i += char.IsSurrogatePair(text, i) ? 2 : 1) count++;
        return count;
    }

    /// <summary>The first <paramref name="count"/> code points of <paramref name="text"/>, or all of them.</summary>
    internal static string First(string text, int count)
    {
        var end = 0;
        for (; count > 0 && end < text.Length; count--)
        {
            end += char.IsSurrogatePair(text, end) ? 2 : 1;
        }

        return text[..end];
    }

    /// <summary>The last <paramref name="count"/> code points of <paramref name="text"/>, or all of them.</summary>
    internal static string Last(string text, int count)
    {
        var start = text.Length;
        for (; count > 0 && start > 0; count--)
        {
            start -= start > 1 && char.IsSurrogatePair(text, start - 2) ? 2 : 1;
        }

        return text[start..];
    }
}
