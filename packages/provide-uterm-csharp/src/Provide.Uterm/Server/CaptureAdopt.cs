//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Platform;

namespace Provide.Uterm.Server;

internal sealed record PamEvent(string Event, string Username, string Tty, int Pid, string Mode, string? CaptureSocket, long? StartTicks, string[]? SshAuthInfo = null)
{
    internal const int MaxBytes = 16384;

    internal static PamEvent? Parse(ReadOnlySpan<byte> line)
    {
        if (line.Length > MaxBytes) return null;
        try
        {
            using var doc = JsonDocument.Parse(Encoding.UTF8.GetString(line));
            var obj = doc.RootElement;
            if (obj.ValueKind != JsonValueKind.Object) return null;
            string Field(string key) => obj.TryGetProperty(key, out var field) && field.ValueKind is JsonValueKind.Number or JsonValueKind.String
                ? field.ToString() : "";
            var kind = Field("event");
            var name = Field("username");
            if (kind is not ("open" or "close") || name.Length == 0) return null;
            _ = int.TryParse(Field("pid"), NumberStyles.Integer, CultureInfo.InvariantCulture, out var pid);
            _ = long.TryParse(Field("start_ticks"), NumberStyles.Integer, CultureInfo.InvariantCulture, out var ticks);
            return new(kind, name, Field("tty"), pid, Field("mode") == "capture" ? "capture" : "notify",
                Field("capture_socket") is { Length: > 0 } path ? path : null, ticks > 0 ? ticks : null,
                obj.TryGetProperty("ssh_auth_info", out var info) && info.ValueKind == JsonValueKind.Array
                    ? info.EnumerateArray().Where(x => x.ValueKind == JsonValueKind.String).Select(x => x.GetString()!)
                        .Where(x => x.Length > 0).Take(4).ToArray() : null);
        }
        catch (Exception ex) when (ex is JsonException or InvalidOperationException) { return null; }
    }
}

internal static class CaptureAdopt
{
    internal static bool TrustedDirectory(UnixFiles.Found dir, uint user) =>
        dir.IsDirectory && (dir.User == 0 || dir.User == user) && (dir.Permissions & 2) == 0;

    internal static bool TrustedFile(UnixFiles.Found record) =>
        record.IsRegular && record.Size is >= 0 and <= PamEvent.MaxBytes && record.User == 0 && (record.Permissions & 0x12) == 0;

    internal static bool Matches(PamEvent login, string dir, int pid, long? ticks) =>
        login is { Event: "open", Mode: "capture", StartTicks: > 0 } && pid > 0 && login.Pid == pid
        && login.StartTicks == ticks && login.CaptureSocket == Path.Combine(dir, $"uterm-cap-{pid}.sock");

    internal static long? StartTicks(int pid)
    {
        if (!OperatingSystem.IsLinux() || pid <= 0) return null;
        try
        {
            var stat = File.ReadAllText($"/proc/{pid}/stat");
            // The command in parentheses can include spaces and right parentheses.
            var end = stat.LastIndexOf(')');
            if (end < 0) return null;
            var fields = stat[(end + 1)..].Split(' ', StringSplitOptions.RemoveEmptyEntries);
            return fields.Length > 19 && long.TryParse(fields[19], NumberStyles.None, CultureInfo.InvariantCulture, out var ticks) ? ticks : null;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return null; }
    }

    private static PamEvent? Read(string path)
    {
        using var handle = UnixFiles.OpenToRead(path).File;
        if (handle.IsInvalid || !TrustedFile(UnixFiles.Look(handle).Found)) return null;
        using var file = new FileStream(handle, FileAccess.Read);
        var bytes = new byte[PamEvent.MaxBytes + 1];
        var length = file.ReadAtLeast(bytes, bytes.Length, throwOnEndOfStream: false);
        return PamEvent.Parse(bytes.AsSpan(0, length));
    }

    internal static IEnumerable<(int, PamEvent?)> Records(string directory)
    {
        if (!OperatingSystem.IsLinux() || !Path.IsPathFullyQualified(directory)) yield break;
        using var dir = UnixFiles.OpenToRead(directory).File;
        if (dir.IsInvalid || !TrustedDirectory(UnixFiles.Look(dir).Found, UnixFiles.User)) yield break;
        // Anchor every open to the directory checked above, even if its name changes.
        var pinned = $"/proc/self/fd/{dir.DangerousGetHandle()}";
        foreach (var path in Directory.EnumerateFiles(pinned, "uterm-cap-*.login").Order(StringComparer.Ordinal))
        {
            var name = Path.GetFileName(path);
            if (name.Length <= 16 || !int.TryParse(name.AsSpan(10, name.Length - 16), NumberStyles.None, CultureInfo.InvariantCulture, out var pid)) continue;
            PamEvent? login;
            try { login = Read(path); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { login = null; }
            yield return (pid, login);
        }
    }
}
