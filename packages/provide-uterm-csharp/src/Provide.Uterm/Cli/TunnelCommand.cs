//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using Provide.Uterm.SshLogin;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm tunnel</c>: a local TCP port at the other end of a tunnel. Port of <c>cli/tunnel.py</c>.</summary>
internal static class TunnelCommand
{
    internal static readonly Command Spec = new(
        "tunnel",
        "forward a local TCP port via tunnel server",
        "Forward a local TCP port through a remote tunnel server.",
        [
            new("PORT", "local TCP port to tunnel", Kind: ArgumentKind.Whole, Least: 1, Most: IPEndPoint.MaxPort),
            TunnelCommands.Server,
            TunnelCommands.Token,
            TunnelCommands.TokenFile,
            TunnelCommands.DisplayName("tcp:<port>"),
        ],
        RunAsync);

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var port = given.Port("PORT");
        // Before there is a tunnel: one to a port that somebody else has would lead nowhere.
        using var listener = new TcpListener(IPAddress.Loopback, port);
        listener.Start();
        var stopped = Root.StoppedAsync();
        return await TunnelCommands.WithTunnelAsync(given, new("tunnel", "tcp", given.Said("--display-name") ?? $"tcp:{port}", port), stopped, e, async (tunnel, answer) =>
        {
            o.WriteLine($"Tunneling localhost:{port}...");
            if (answer.ShareUrl.Length > 0)
            {
                o.WriteLine($"  Share: {PlainText.WithoutControls(answer.ShareUrl)}");
                TunnelCommands.SayHowLong(answer, o);
            }

            o.WriteLine();
            o.WriteLine("Connected. Press Ctrl+C to stop.");
            o.Flush();
            using var stop = new CancellationTokenSource();
            _ = stopped.ContinueWith(_ => stop.Cancel(), CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
            await new TcpForward(tunnel).RunAsync(listener, port, stop.Token).ConfigureAwait(false);
            return !stop.IsCancellationRequested;
        }).ConfigureAwait(false);
    }
}
