//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Conformance;

/// <summary>What the live driver is called with: long options, each with a value.</summary>
internal static class DriverFlags
{
    /// <exception cref="ArgumentException">
    /// An option without a value. A token starts with a dash one time in 64, so it is not
    /// taken for an option either: <c>--token=VALUE</c> says what it is.
    /// </exception>
    internal static Dictionary<string, string> Read(string[] args)
    {
        var flags = new Dictionary<string, string>(StringComparer.Ordinal);
        for (var at = 0; at < args.Length; at++)
        {
            var (arg, equals) = (args[at], args[at].IndexOf('=', StringComparison.Ordinal));
            if (!arg.StartsWith("--", StringComparison.Ordinal)) throw new ArgumentException($"unrecognized argument {arg}");
            if (equals >= 0)
            {
                flags[arg[2..equals]] = arg[(equals + 1)..];
                continue;
            }

            if (at + 1 == args.Length || args[at + 1].StartsWith('-'))
                throw new ArgumentException($"argument {arg}: expected one argument (use {arg}=VALUE for a value starting with '-')");
            flags[arg[2..]] = args[++at];
        }

        return flags;
    }
}
