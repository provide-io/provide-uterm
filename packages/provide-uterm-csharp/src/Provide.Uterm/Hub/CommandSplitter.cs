//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Hub;

/// <summary>
/// Splits a shell command chain at <c>;</c>, <c>&amp;&amp;</c>, <c>||</c> and <c>|</c>,
/// outside quotes and escapes, so a policy judges every command of it. Port of
/// the reference's <c>semantics.CommandSplitter</c>.
/// </summary>
public static class CommandSplitter
{
    public static IReadOnlyList<string> Split(string command)
    {
        var parts = new List<string>();
        char? quote = null;
        var start = 0;
        for (var i = 0; i < command.Length; i++)
        {
            var c = command[i];
            if (c == '\\' && quote != '\'')
            {
                i++;
            }
            else if (quote is not null)
            {
                quote = c == quote ? null : quote;
            }
            else if (c is '\'' or '"')
            {
                quote = c;
            }
            else if (c is ';' or '|' || (c == '&' && i + 1 < command.Length && command[i + 1] == '&'))
            {
                Add(command[start..i]);
                i += c != ';' && i + 1 < command.Length && command[i + 1] == c ? 1 : 0;
                start = i + 1;
            }
        }

        Add(command[start..]);
        return parts;

        void Add(string part)
        {
            if (part.Trim() is { Length: > 0 } trimmed)
            {
                parts.Add(trimmed);
            }
        }
    }
}
