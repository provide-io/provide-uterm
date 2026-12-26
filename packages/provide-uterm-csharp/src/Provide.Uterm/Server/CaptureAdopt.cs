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

    internal static PamEvent? Read(Stream file)
    {
        var bytes = new byte[MaxBytes + 1];
        var length = file.ReadAtLeast(bytes, bytes.Length, throwOnEndOfStream: false);
        return Parse(bytes.AsSpan(0, length));
    }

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

    internal static long? StartTicks(int pid) => LinuxProcessTree.Local?.StartTicks(pid);

    private static PamEvent? Read(string path)
    {
        var opened = UnixFiles.OpenToRead(path);
        using var handle = opened.File;
        // A login can disappear between enumeration and open. Report other read failures.
        if (handle.IsInvalid && opened.Error != UnixFiles.NotFound) throw new IOException(UnixFiles.ErrorName(opened.Error));
        if (handle.IsInvalid || !TrustedFile(UnixFiles.Look(handle).Found)) return null;
        using var file = new FileStream(handle, FileAccess.Read);
        return PamEvent.Read(file);
    }

    internal static IEnumerable<(int, PamEvent?)> Records(string directory, Action<string>? warn = null)
    {
        if (!OperatingSystem.IsLinux() || !Path.IsPathFullyQualified(directory)) yield break;
        var opened = UnixFiles.OpenToRead(directory);
        using var dir = opened.File;
        // Before the first login the directory may not exist. Other failures
        // must reach the startup warning rather than masquerade as an empty scan.
        if (opened.Error == UnixFiles.NotFound) yield break;
        if (dir.IsInvalid || !TrustedDirectory(UnixFiles.Look(dir).Found, UnixFiles.User))
            throw new UnauthorizedAccessException("capture directory unavailable or untrusted");
        // Anchor every open to the directory checked above, even if its name changes.
        var pinned = $"/proc/self/fd/{dir.DangerousGetHandle()}";
        foreach (var record in LoginFiles(pinned, warn)) yield return record;
    }

    internal static IEnumerable<(int, PamEvent?)> LoginFiles(string pinned, Action<string>? warn)
    {
        foreach (var path in Directory.EnumerateFiles(pinned, "uterm-cap-*.login").Order(StringComparer.Ordinal))
        {
            var name = Path.GetFileName(path);
            if (name.Length <= 16 || !int.TryParse(name.AsSpan(10, name.Length - 16), NumberStyles.None, CultureInfo.InvariantCulture, out var pid)) continue;
            PamEvent? login;
            try { login = Read(path); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                warn?.Invoke($"pam_capture_adopt_skipped pid={pid} reason=record_unreadable");
                login = null;
            }
            yield return (pid, login);
        }
    }
}
