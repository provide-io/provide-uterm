//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Defaults;

/// <summary>
/// Default host/port constants for provide-uterm transports.
/// Port of provide.uterm.defaults / packages/provide-uterm-go/defaults.
/// </summary>
public static class TerminalDefaults
{
    public const int OwnerOnlyCaptureSocketMode = 384; // 0o600
    public const int OwnerAndGroupCaptureSocketMode = 432; // 0o660
    public const int PreviousKeepDays = 0;
    public const int PreviousScrollbackLines = 1000;
    public const int MaxPreviousKeepDays = 3650;
    public const int MaxPreviousScrollbackLines = 10000;

    public const string TelnetHost = "127.0.0.1";
    public const int TelnetPort = 2102;
    public const int SshPort = 2222;
    public const int GatewayTelnetPort = 2112;
    public const int GatewaySshPort = 2222;

    public const string BindAll = "0.0.0.0";
    public const int ProxyPort = 8765;
    public const string ProxyWsPath = "/ws/terminal";
    public const int ProxyPollMs = 50;
    public const string ServerHost = "127.0.0.1";
    public const int ServerPort = 8780;
    public const int TelnetRemotePort = 23;
    public const int SshRemotePort = 22;
    public const int WsPingInterval = 20;
    public const int WsPingTimeout = 20;
    /// <summary>TCP/TLS/HTTP opening deadline (seconds).</summary>
    public const double WsOpenTimeout = 10.0;
    public const int WsCloseTimeout = 10;
    /// <summary>How long a server that shuts down waits for open connections (seconds), before it ends them.</summary>
    public const int ShutdownLimitS = 10;
    /// <summary>How long it may take to reach a graphical console and to agree with it on a session (seconds).</summary>
    public const int ConsoleHandshakeS = 15;
    public const int ReconnectMaxRetries = 5;
    public const double ReconnectBaseBackoffS = 0.5;
    public const double ReconnectMaxBackoffS = 30.0;
    /// <summary>
    /// Window (seconds) that coalesces change-driven snapshot pushes, so a burst
    /// of output does not put one rendered screen on the wire per chunk.
    /// </summary>
    public const double SnapshotPushDebounceS = 0.1;
    /// <summary>Most characters a hub retains per terminal event.</summary>
    public const int MaxEventDataChars = 8192;

    /// <summary>Ask idle peers for a reply so an abandoned socket is eventually released.</summary>
    internal static void ConfigureWebSockets(Microsoft.AspNetCore.Builder.WebSocketOptions options)
    {
        options.KeepAliveInterval = TimeSpan.FromSeconds(WsPingInterval);
        options.KeepAliveTimeout = TimeSpan.FromSeconds(WsPingTimeout);
    }

    /// <summary>Default resume-token file path (~/.uterm/session_token).</summary>
    public static string TokenFile()
    {
        var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        return Path.Combine(home, ".uterm", "session_token");
    }
}
