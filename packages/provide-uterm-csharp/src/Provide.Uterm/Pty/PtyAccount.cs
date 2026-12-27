//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Runtime.InteropServices;
using Provide.Uterm.Platform;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Pty;

/// <summary>Resolve an administrator's PTY identity before narrowing any number to uid_t or gid_t.</summary>
internal sealed record PtyAccount(string Name, uint Uid, uint Gid, string Home, string Shell, bool Known = true)
{
    private const string Helper = "/usr/bin/setpriv";

    internal static PtyAccount? Resolve(IReadOnlyDictionary<string, object?> config,
        Func<string?, uint?, PtyAccount?> lookup, bool allowRoot = false)
    {
        var requested = config.GetValueOrDefault("run_as_uid");
        var group = config.GetValueOrDefault("run_as_gid");
        var spec = config.GetValueOrDefault("run_as");
        var user = config.GetValueOrDefault("username");
        if (requested is null && spec is null && user is null && group is null) return null;
        if (requested is null && spec is string text)
        {
            var parts = text.Split(':');
            if (parts.Length == 2)
            {
                requested = long.Parse(parts[0], CultureInfo.InvariantCulture);
                group = long.Parse(parts[1], CultureInfo.InvariantCulture);
            }
            else if (long.TryParse(text, CultureInfo.InvariantCulture, out var numeric)) requested = numeric;
            else user = text;
        }
        else requested ??= spec;

        uint? gid = group is null ? null : Id("gid", group);
        PtyAccount account;
        if (requested is not null)
        {
            var uid = Id("uid", requested);
            Check(uid, gid);
            account = lookup(null, uid) ?? new(uid.ToString(CultureInfo.InvariantCulture), uid, uid, "/", "/bin/sh", false);
        }
        else
        {
            if (user is not string name) throw new ArgumentException("a PTY group requires an account");
            if (name.Length > 0) ProgramConfig.ValidateUsername(name);
            account = lookup(name, null) ?? throw new ArgumentException($"no such OS user: {PyText.PyRepr(name)}");
        }

        var resolved = account with { Gid = gid ?? account.Gid };
        Check(resolved.Uid, resolved.Gid);
        return resolved;

        void Check(uint uid, uint? selected)
        {
            if (uid == uint.MaxValue || selected == uint.MaxValue) throw new ArgumentException("invalid system account");
            if (!allowRoot && (uid == 0 || selected == 0))
                throw new ArgumentException($"resolving to privileged {uid}:{selected?.ToString(CultureInfo.InvariantCulture) ?? "None"} is not allowed");
        }
    }

    private static uint Id(string key, object value)
    {
        if (value is int or uint or long or ulong or System.Numerics.BigInteger
            && uint.TryParse(value.ToString(), CultureInfo.InvariantCulture, out var id) && id < uint.MaxValue) return id;
        var shown = value is string text ? PyText.PyRepr(text) : value.ToString();
        throw new ArgumentException($"{key} must be an integer from 0 to 4294967294; got {shown}");
    }

    // Only the trusted system helper sees the server's privilege. No shell lookup, no arbitrary
    // loader variables, no inherited supplementary groups or server working directory.
    internal (string File, string[] Args, Dictionary<string, string> Environment) Launch(
        string command, string[] arguments, Dictionary<string, string> extra)
    {
        if (Uid is 0 or uint.MaxValue || Gid is 0 or uint.MaxValue) throw new ArgumentException("invalid PTY account");
        if (extra.Keys.Any(key => key is not ("TERM" or "LANG" or "TZ" or "COLORTERM")))
            throw new ArgumentException("switched PTY environment accepts TERM, LANG, TZ or COLORTERM only");
        Dictionary<string, string> environment = new()
        {
            ["PATH"] = "/usr/bin:/bin", ["TERM"] = "xterm-256color",
            ["HOME"] = Home, ["USER"] = Name, ["LOGNAME"] = Name, ["SHELL"] = Shell,
        };
        foreach (var (key, value) in extra) environment[key] = value;
        return (Helper, [$"--reuid={Uid}", $"--regid={Gid}", Known ? "--init-groups" : "--clear-groups",
            "--no-new-privs", "--", command, .. arguments], environment);
    }

    internal static void RequireSwitchAuthority(uint? linuxUid, UnixFiles.Found helper)
    {
        if (linuxUid != 0)
            throw new NotSupportedException("PTY account switching requires a Linux server running as root");
        if (!helper.IsRegular || helper.User != 0 || (helper.Permissions & 0x12) != 0)
            throw new NotSupportedException("PTY account switching requires a trusted /usr/bin/setpriv");
    }

    internal static PtyAccount ForProgram(IReadOnlyDictionary<string, object?> config)
    {
        uint? linuxUid = OperatingSystem.IsLinux() ? UnixFiles.User : null;
        RequireSwitchAuthority(linuxUid, linuxUid == 0 ? UnixFiles.Look(Helper).Found : default);
        return Resolve(config, Lookup) ?? throw new ArgumentException("PTY account required");
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct Passwd
    {
        internal IntPtr Name, Password;
        internal uint Uid, Gid;
        internal IntPtr Gecos, Home, Shell;

        // Copy every borrowed string before the lookup buffer goes out of scope.
        internal readonly PtyAccount? Decode(int rc, IntPtr result)
        {
            if (rc != 0) throw new IOException("PTY account lookup failed");
            if (result == IntPtr.Zero) return null;
            return new(Marshal.PtrToStringUTF8(Name)!, Uid, Gid,
                Marshal.PtrToStringUTF8(Home) ?? "/", Marshal.PtrToStringUTF8(Shell) ?? "/bin/sh");
        }
    }

    [DllImport("libc")]
    private static extern int getpwnam_r([MarshalAs(UnmanagedType.LPUTF8Str)] string name, out Passwd entry, IntPtr buffer, nuint size, out IntPtr result);

    [DllImport("libc")]
    private static extern int getpwuid_r(uint uid, out Passwd entry, IntPtr buffer, nuint size, out IntPtr result);

    private static PtyAccount? Lookup(string? name, uint? uid)
    {
        const int size = 65536;
        var buffer = Marshal.AllocHGlobal(size);
        try
        {
            var rc = uid is { } id
                ? getpwuid_r(id, out var entry, buffer, size, out var result)
                : getpwnam_r(name!, out entry, buffer, size, out result);
            return entry.Decode(rc, result);
        }
        finally { Marshal.FreeHGlobal(buffer); }
    }
}
