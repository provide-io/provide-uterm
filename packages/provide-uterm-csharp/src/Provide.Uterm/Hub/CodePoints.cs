//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Hub;

/// <summary>Text measured in code points, as Python measures it, and not in UTF-16 units.</summary>
internal static class CodePoints
{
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
}
