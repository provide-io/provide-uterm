//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;

namespace Provide.Uterm.Platform;

/// <summary>Process identity and the parent chain from one Linux procfs mount.</summary>
internal sealed class LinuxProcessTree(string root)
{
    internal static LinuxProcessTree? Local { get; } = OperatingSystem.IsLinux() ? new("/proc") : null;

    private string Entry(int pid, string file) => Path.Combine(root, pid.ToString(CultureInfo.InvariantCulture), file);

    internal long? StartTicks(int pid)
    {
        if (pid <= 0) return null;
        try
        {
            var stat = File.ReadAllText(Entry(pid, "stat"));
            // The command in parentheses can include spaces and right parentheses.
            var end = stat.LastIndexOf(')');
            if (end < 0) return null;
            var fields = stat[(end + 1)..].Split(' ', StringSplitOptions.RemoveEmptyEntries);
            return fields.Length > 19 && long.TryParse(fields[19], NumberStyles.None, CultureInfo.InvariantCulture, out var ticks) ? ticks : null;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return null; }
    }

    internal bool BelongsTo(int pid, long loginPid)
    {
        try
        {
            for (var steps = 0; steps < 64 && pid > 0; steps++)
            {
                if (loginPid == pid) return true;
                var parent = File.ReadLines(Entry(pid, "status")).FirstOrDefault(line => line.StartsWith("PPid:", StringComparison.Ordinal));
                if (parent is null || !int.TryParse(parent.AsSpan(5), NumberStyles.Integer, CultureInfo.InvariantCulture, out pid)) break;
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }

        return false;
    }
}
