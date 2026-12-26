//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Colors;
using Provide.Uterm.Defaults;
using Provide.Uterm.Gateway;
using Provide.Uterm.Server;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm listen</c>: telnet clients at a terminal of a server. Port of <c>_cmd_listen</c>.</summary>
internal static class ListenCommand
{
    internal static readonly Command Spec = new(
        "listen",
        "telnet client -> remote WS server (start a TCP listener)",
        "Accept traditional telnet clients and proxy them to a remote WebSocket terminal server.",
        [
            new("WS_URL", "upstream WebSocket terminal URL"),
            new("--port", $"telnet TCP listen port (default: {TerminalDefaults.GatewayTelnetPort})", "PORT", "-p", ArgumentKind.Whole, $"{TerminalDefaults.GatewayTelnetPort}", Least: 0, Most: IPEndPoint.MaxPort),
            new("--bind", $"bind address (default: {TerminalDefaults.BindAll})", "ADDR", Default: TerminalDefaults.BindAll),
            new("--color-mode", "ANSI color downgrade mode (default: passthrough)", Default: "passthrough", Choices: ["passthrough", "256", "16"]),
            new(
                "--text-encoding",
                "how the text of the server becomes the bytes of the telnet client: latin-1 (default) for a server whose characters stand for bytes, "
                + "cp437 or utf-8 for one that sends real text, by what the client reads",
                "TEXT_ENCODING",
                Default: "latin-1"),
            new("--no-iac-negotiate", "do not ask the telnet client for its terminal, whose colours the server is told otherwise", Kind: ArgumentKind.Switch),
            new(
                "--allow-unauthenticated-telnet",
                "Explicitly allow the plaintext telnet listener on a non-loopback bind address. Only use this behind another access-control layer.",
                Kind: ArgumentKind.Switch),
        ],
        RunAsync);

    /// <summary>The encoding that somebody has named in one of the ways that Python knows.</summary>
    internal static GatewayEncoding? EncodingOf(string name) => name.ToLowerInvariant().Replace('_', '-') switch
    {
        "latin-1" or "latin1" or "l1" or "iso-8859-1" or "iso8859-1" => GatewayEncoding.Latin1,
        "cp437" or "437" or "ibm437" => GatewayEncoding.Cp437,
        "utf-8" or "utf8" => GatewayEncoding.Utf8,
        _ => null,
    };

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var url = given.Needed("WS_URL");
        // Not repeated: it may hold a secret.
        if (!Uri.TryCreate(url, UriKind.Absolute, out var upstream) || upstream.Scheme is not ("ws" or "wss") || upstream.Fragment.Length > 0)
            throw new UsageException("WS_URL must be a ws:// or wss:// URL without a fragment");
        if (EncodingOf(given.Needed("--text-encoding")) is not { } encoding)
            throw new UsageException($"argument --text-encoding: must be latin-1, cp437 or utf-8, got '{given.Needed("--text-encoding")}'");
        var (bind, port) = (given.Needed("--bind"), given.Port("--port"));
        if (port == 0) throw new InvalidOperationException("--port must be non-zero");
        var options = new GatewayOptions
        {
            Colors = given.Needed("--color-mode") switch { "256" => ColorMode.Mode256, "16" => ColorMode.Mode16, _ => ColorMode.Passthrough },
            Encoding = encoding,
            Negotiate = !given.Has("--no-iac-negotiate"),
        };
        var stopped = Root.StoppedAsync();
        await using var telnet = new TelnetGateway
        {
            AllowUnauthenticated = given.Has("--allow-unauthenticated-telnet"),
            OnAccept = (client, ct) => GatewayDrive.RunAsync(client, url, options, ct),
        };
        await telnet.StartAsync(bind, port).ConfigureAwait(false);
        o.WriteLine($"uterm listen  telnet://{bind}:{telnet.Port}  ->  {ConnectorSecrets.DisplayUrl(url)}");
        o.Flush();
        await stopped.ConfigureAwait(false);
        return 0;
    }
}
