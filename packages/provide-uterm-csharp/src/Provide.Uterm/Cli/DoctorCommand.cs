//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using Provide.Uterm.Defaults;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Cli;

/// <summary>Result of a single <c>uterm doctor</c> diagnostic check.</summary>
public sealed record DoctorCheck(string Name, string Status, string Detail);

/// <summary>
/// <c>uterm doctor</c> — environment and installation diagnostics.
/// Parity with Python <c>provide.uterm.cli.doctor</c>.
/// </summary>
public static class DoctorCommand
{
    public const string StatusPass = "PASS";
    public const string StatusWarn = "WARN";
    public const string StatusFail = "FAIL";

    public static DoctorCheck CheckRuntimeVersion() => CheckRuntimeVersion(Environment.Version);

    internal static DoctorCheck CheckRuntimeVersion(Version ver)
    {
        if (ver.Major >= 10)
        {
            return new DoctorCheck("dotnet", StatusPass, $".NET {ver} (>= 10.0)");
        }

        return new DoctorCheck("dotnet", StatusFail, $".NET {ver} is unsupported; requires >= 10.0");
    }

    public static DoctorCheck CheckPtySupport()
    {
        var available = NativeUnixPty.TryProbeOpenPty(out var detail);
        return PtyResult(available, detail);
    }

    internal static DoctorCheck PtyResult(bool available, string detail)
    {
        if (available)
        {
            return new DoctorCheck("pty", StatusPass, detail);
        }

        return new DoctorCheck("pty", StatusWarn, $"PTY unavailable: {detail}");
    }

    public static DoctorCheck CheckServerPackage() =>
        new("server", StatusPass, $"Provide.Uterm {Root.Version} (ASP.NET Core Kestrel ready)");

    public static DoctorCheck CheckFrontendAssets(string? frontendDir = null)
    {
        var dir = frontendDir ?? Environment.GetEnvironmentVariable("UTERM_FRONTEND_DIR");
        if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir))
        {
            return new DoctorCheck(
                "frontend",
                StatusWarn,
                "UTERM_FRONTEND_DIR not configured or missing (UI disabled; API-only mode still works)");
        }

        var hasManifest = File.Exists(Path.Combine(dir, "vite-manifest.json")) ||
                          File.Exists(Path.Combine(dir, ".vite", "manifest.json"));
        if (!hasManifest)
        {
            return new DoctorCheck(
                "frontend",
                StatusWarn,
                $"frontend directory {dir} missing Vite manifest (UI disabled; API-only mode still works)");
        }

        return new DoctorCheck("frontend", StatusPass, "built frontend assets present");
    }

    public static DoctorCheck CheckPortAvailable(int port, string host = "127.0.0.1")
    {
        if (!IPAddress.TryParse(host, out var addr))
        {
            addr = IPAddress.Loopback;
        }

        using var listener = new TcpListener(addr, port);
        try
        {
            listener.Start();
            return new DoctorCheck("port", StatusPass, $"{host}:{port} is available");
        }
        catch (SocketException ex)
        {
            return new DoctorCheck("port", StatusWarn, $"{host}:{port} in use ({ex.Message})");
        }
    }

    public static DoctorCheck CheckDevTokenPermissions(string? explicitPath = null) =>
        CheckDevTokenPermissions(explicitPath, OsPlatform.HasUnixFileModes ? ReadUnixFileMode : null);

    internal static DoctorCheck CheckDevTokenPermissions(string? explicitPath, Func<string, UnixFileMode>? readMode)
    {
        var path = DevIdp.ResolvedTokenPath(explicitPath);
        if (!File.Exists(path))
        {
            return new DoctorCheck(
                "dev-token",
                StatusPass,
                $"{path} not present (created on `uterm server` start)");
        }

        if (readMode is null)
        {
            return new DoctorCheck("dev-token", StatusPass, $"{path} present");
        }

        try
        {
            var mode = readMode(path);
            var numeric = (int)mode;
            if ((numeric & 0x3F) != 0) // 0o077 = 0x3F
            {
                return new DoctorCheck(
                    "dev-token",
                    StatusWarn,
                    $"{path} has mode {Convert.ToString(numeric, 8).PadLeft(4, '0')}; tighten with `chmod 600 {path}`");
            }

            return new DoctorCheck(
                "dev-token",
                StatusPass,
                $"{path} (mode {Convert.ToString(numeric, 8).PadLeft(4, '0')})");
        }
        catch (Exception ex)
        {
            return new DoctorCheck("dev-token", StatusWarn, $"cannot stat {path}: {ex.Message}");
        }
    }

#pragma warning disable CA1416 // reached only behind OsPlatform.HasUnixFileModes
    private static UnixFileMode ReadUnixFileMode(string path) => File.GetUnixFileMode(path);
#pragma warning restore CA1416

    public static IReadOnlyList<DoctorCheck> RunChecks(
        int port = TerminalDefaults.ServerPort,
        string? frontendDir = null,
        string? tokenPath = null) =>
        new List<DoctorCheck>
        {
            CheckRuntimeVersion(),
            CheckPtySupport(),
            CheckServerPackage(),
            CheckFrontendAssets(frontendDir),
            CheckPortAvailable(port),
            CheckDevTokenPermissions(tokenPath),
        };

    public static string FormatReport(IReadOnlyList<DoctorCheck> checks)
    {
        var nameWidth = checks.Count == 0 ? 8 : checks.Max(c => c.Name.Length);
        return string.Join(
            "\n",
            checks.Select(c => $"[{c.Status,-4}] {c.Name.PadRight(nameWidth)}  {c.Detail}"));
    }

    internal static readonly Command Spec = new(
        "doctor", "Check the local environment", "Check frontend assets, port availability and token permissions.",
        [new("--port", "port to check", "PORT", Kind: ArgumentKind.Whole, Default: TerminalDefaults.ServerPort.ToString(System.Globalization.CultureInfo.InvariantCulture), Least: 0, Most: 65535),
         new("--json", "write machine-readable diagnostics as JSON", Kind: ArgumentKind.Switch)],
        ExecuteAsync);

    private static Task<int> ExecuteAsync(Given given, TextWriter o, TextWriter e)
    {
        var checks = RunChecks(port: given.Port("--port"));
        var ok = checks.All(check => check.Status != StatusFail);
        if (given.Has("--json"))
        {
            o.WriteLine(JsonSerializer.Serialize(new
            {
                ok,
                checks = checks.Select(check => new
                {
                    name = check.Name == "dotnet" ? "runtime" : check.Name,
                    status = check.Status,
                    message = check.Detail,
                }),
            }));
        }
        else
        {
            o.WriteLine(FormatReport(checks));
        }
        return Task.FromResult(ok ? 0 : 1);
    }
}
