//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;

namespace Provide.Uterm.Pty;

/// <summary>
/// The environment of a program that is started for a session (Python <c>pty.environment</c>).
/// Whoever may type in the session can read all of it. The server's own holds signing keys,
/// bearer tokens and API keys, so of it a program gets only what is named here. No rule may
/// let a <c>UTERM_*</c> name through.
/// </summary>
internal static class ChildEnvironment
{
    private static readonly string[] FromTheServer =
    [
        "PATH", "LANG", "TZ", "TMPDIR", "TMP", "TEMP", "TERM",
        // Of the user the server runs as, who is the program's too.
        "HOME", "SHELL", "USER", "LOGNAME",
        // Windows: a program may not start, or not find its libraries, without.
        "SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "APPDATA", "LOCALAPPDATA", "USERPROFILE",
    ];

    /// <summary>What a program gets of <paramref name="server"/>; Windows does not tell names apart by case.</summary>
    internal static Dictionary<string, string> Of(IReadOnlyDictionary<string, string> server, bool ignoreCase)
    {
        var how = ignoreCase ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
        return server
            .Where(one => one.Key.StartsWith("LC_", how) || FromTheServer.Any(name => name.Equals(one.Key, how)))
            .ToDictionary(one => one.Key, one => one.Value);
    }

    /// <summary>What a program gets of this process.</summary>
    internal static Dictionary<string, string> OfThisProcess() => Of(ThisProcess(), OperatingSystem.IsWindows());

    /// <summary>All of this process's own environment.</summary>
    internal static Dictionary<string, string> ThisProcess() =>
        Environment.GetEnvironmentVariables().Cast<DictionaryEntry>().ToDictionary(one => (string)one.Key, one => (string)one.Value!);
}
