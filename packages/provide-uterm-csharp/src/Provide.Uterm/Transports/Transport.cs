//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Defaults;
using Provide.Uterm.Emulator;

namespace Provide.Uterm.Transports;

public static class TransportDefaults
{
    public const int DefaultCols = 80;
    public const int DefaultRows = 25;
    public const string DefaultTerm = "ANSI";
    public static readonly TimeSpan DefaultConnectTimeout = TimeSpan.FromSeconds(30);
}

public sealed class WsOptions
{
    public string Url { get; set; } = "";
    public string Origin { get; set; } = "";
    public Dictionary<string, string> Headers { get; set; } = new();
    public bool SendBinary { get; set; }
    public TimeSpan OpenTimeout { get; set; } = TimeSpan.FromSeconds(TerminalDefaults.WsOpenTimeout);
    public TimeSpan PingInterval { get; set; } = TimeSpan.FromSeconds(TerminalDefaults.WsPingInterval);
    public TimeSpan PingTimeout { get; set; } = TimeSpan.FromSeconds(TerminalDefaults.WsPingTimeout);
    public TimeSpan CloseTimeout { get; set; } = TimeSpan.FromSeconds(TerminalDefaults.WsCloseTimeout);

    /// <summary>For text messages only. Sessions default to Latin-1, raw transports to UTF-8.</summary>
    public ReceiveEncoding? TextFrameEncoding { get; set; }

    internal WsOptions ForSession(string url)
    {
        var copy = (WsOptions)MemberwiseClone();
        copy.Url = url;
        copy.TextFrameEncoding ??= ReceiveEncoding.Latin1;
        return copy;
    }
}

public sealed class SshKeyAuth
{
    public byte[] PrivateKeyPem { get; set; } = Array.Empty<byte>();
    public byte[] Passphrase { get; set; } = Array.Empty<byte>();
}

public sealed class SshOptions
{
    public string User { get; set; } = "";

    /// <summary>The password, which may be empty; null is none.</summary>
    public string? Password { get; set; }

    public List<SshKeyAuth> Keys { get; set; } = new();
    public List<string> KnownHostsFiles { get; set; } = new();
    public bool InsecureSkipHostKeyVerify { get; set; }
}

public sealed class ConnectOptions
{
    public int Cols { get; set; }
    public int Rows { get; set; }
    public string Term { get; set; } = "";
    public TimeSpan Timeout { get; set; }

    /// <summary>
    /// Where the host is, for one whose addresses have been judged: only they are dialled, and
    /// its name is not looked up again, for the second answer would be one that nobody judged.
    /// </summary>
    internal IReadOnlyList<System.Net.IPAddress>? Addresses { get; init; }

    public WsOptions Ws { get; set; } = new();
    public SshOptions Ssh { get; set; } = new();

    public ConnectOptions WithDefaults()
    {
        if (Cols == 0)
        {
            Cols = TransportDefaults.DefaultCols;
        }

        if (Rows == 0)
        {
            Rows = TransportDefaults.DefaultRows;
        }

        if (string.IsNullOrEmpty(Term))
        {
            Term = TransportDefaults.DefaultTerm;
        }

        if (Timeout <= TimeSpan.Zero)
        {
            Timeout = TransportDefaults.DefaultConnectTimeout;
        }

        return this;
    }
}

/// <summary>
/// Connection transport interface implemented by telnet, WebSocket, and SSH.
/// Port of packages/provide-uterm-go/transports.
/// </summary>
public interface IConnectionTransport
{
    Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default);
    Task DisconnectAsync(CancellationToken cancellationToken = default);
    Task SendAsync(byte[] data, CancellationToken cancellationToken = default);
    Task<byte[]> ReceiveAsync(int maxBytes, TimeSpan timeout, CancellationToken cancellationToken = default);
    bool IsConnected();
}

public static class TransportErrors
{
    /// <summary>Not a close: the transport was never connected, or was disconnected by this side.</summary>
    public static readonly Exception NotConnected = new InvalidOperationException("not connected");

    /// <summary>
    /// Untyped close kept for callers that reference it. Transports now throw a
    /// <see cref="TransportClosedException"/> (also an <see cref="IOException"/>) that
    /// says who closed the connection.
    /// </summary>
    public static readonly Exception ConnectionClosed = new IOException("connection closed by remote");
}
