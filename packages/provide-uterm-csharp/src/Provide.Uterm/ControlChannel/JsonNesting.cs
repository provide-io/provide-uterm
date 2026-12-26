//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.ControlChannel;

/// <summary>
/// How deep a JSON text nests, counted in the text itself, before it is parsed. All
/// other JSON is held to 64 levels by the parser of .NET, which counts as it reads.
/// </summary>
internal static class JsonNesting
{
    /// <summary>The most levels of JSON from outside. A control frame has a lower limit of its own.</summary>
    public const int MaxDepth = 64;

    /// <summary>Whether brackets outside of strings open more than <paramref name="limit"/> levels.</summary>
    public static bool IsDeeperThan(ReadOnlySpan<byte> json, int limit)
    {
        var levels = 0;
        var inString = false;
        for (var at = 0; at < json.Length; at++)
        {
            switch (json[at])
            {
                case (byte)'\\' when inString:
                    at++; // whatever is escaped, it does not end the string
                    break;
                case (byte)'"':
                    inString = !inString;
                    break;
                case (byte)'[' or (byte)'{' when !inString:
                    if (++levels > limit) return true;
                    break;
                case (byte)']' or (byte)'}' when !inString:
                    levels--;
                    break;
            }
        }

        return false;
    }
}
