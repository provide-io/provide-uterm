//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using Provide.Uterm.SshLogin;
using Provide.Uterm.TunnelClient;
using Agent = Provide.Uterm.TunnelClient.Client;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm inspect</c>: viewers see the requests to a local port, and may hold them. Port of <c>cli/inspect.py</c>.</summary>
internal static class InspectCommand
{
    private const double LongestHold = 86_400;

    internal static readonly Command Spec = new(
        "inspect",
        "HTTP reverse proxy with traffic inspection via tunnel server",
        "Forward HTTP traffic to a local port through a remote tunnel server with structured inspection.",
        [
            new("PORT", "local HTTP target port to inspect", Kind: ArgumentKind.Whole, Least: 1, Most: IPEndPoint.MaxPort),
            TunnelCommands.Server,
            new("--listen-port", "local proxy listen port (0 = auto-assign, default: 0)", "PORT", Kind: ArgumentKind.Whole, Default: "0", Least: 0, Most: IPEndPoint.MaxPort),
            TunnelCommands.Token,
            TunnelCommands.TokenFile,
            TunnelCommands.DisplayName("http:<port>"),
            new("--intercept", "enable HTTP request interception (pause before forwarding)", Kind: ArgumentKind.Switch),
            new("--intercept-timeout", "seconds to wait for browser action (default: 30)", "SECONDS", Kind: ArgumentKind.Number, Default: "30", Least: 1, Most: LongestHold),
            new("--intercept-timeout-action", "action on timeout: forward (default) or drop", Default: "forward", Choices: ["forward", "drop"]),
        ],
        RunAsync);

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var port = given.Port("PORT");
        var gate = new InterceptGate(given.Number("--intercept-timeout"), given.Needed("--intercept-timeout-action")) { Enabled = given.Has("--intercept") };
        var stopped = Root.StoppedAsync();
        return await TunnelCommands.WithTunnelAsync(given, new("inspect", "http", given.Said("--display-name") ?? $"http:{port}", port), stopped, e, async (tunnel, answer) =>
        {
            // Two requests may end at the same time.
            var log = TextWriter.Synchronized(e);
            await using var proxy = new HttpInspectProxy(port, gate, frame => tunnel.SendFrameAsync(frame), log.WriteLine);
            await proxy.StartAsync(given.Port("--listen-port")).ConfigureAwait(false);
            await proxy.OpenAsync().ConfigureAwait(false);
            o.WriteLine($"Inspecting HTTP traffic on localhost:{port}");
            if (answer.ShareUrl.Length > 0)
            {
                o.WriteLine($"  Share: {PlainText.WithoutControls(answer.ShareUrl)}");
                TunnelCommands.SayHowLong(answer, o);
            }

            if (gate.Enabled) o.WriteLine($"  Intercept: ON (timeout: {gate.TimeoutS.ToString("0.0###", CultureInfo.InvariantCulture)}s, action: {gate.TimeoutAction})");
            o.WriteLine("Press Ctrl+C to stop.");
            o.WriteLine();
            o.Flush();
            // The reference never says which port it took. With what is said of each request.
            log.WriteLine($"proxy listening on http://localhost:{proxy.Port}");
            var isLost = await Task.WhenAny(ReceiveAsync(tunnel, proxy), stopped).ConfigureAwait(false) != stopped;
            proxy.LetGo();
            return isLost;
        }, answer => o.WriteLine($"Creating tunnel... done{(answer.Id.Length > 0 ? $" ({PlainText.WithoutControls(answer.Id)})" : "")}")).ConfigureAwait(false);
    }

    /// <summary>Do what viewers ask for, until the tunnel ends.</summary>
    private static async Task ReceiveAsync(Agent tunnel, HttpInspectProxy proxy)
    {
        try
        {
            while (true) await proxy.TakeAsync(await tunnel.RecvMessageAsync().ConfigureAwait(false)).ConfigureAwait(false);
        }
        catch (Exception error) when (Agent.IsEnd(error))
        {
            // Whoever looked at the traffic is there no more, and this was for them.
        }
    }
}
