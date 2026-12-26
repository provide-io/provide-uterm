//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Auth;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm server</c>. Port of <c>server/cli.py</c>.</summary>
internal static class ServerCommand
{
    internal static readonly Command Spec = new(
        "server",
        "run the reference hosted terminal server",
        "Run the provide-uterm reference server (FastAPI + TermHub).",
        [
            new("--config", "Path to a TOML config file", "CONFIG"),
            new("--host", "Override the bind host", "HOST"),
            new("--port", "Override the bind port", "PORT", Kind: ArgumentKind.Whole, Least: 0, Most: IPEndPoint.MaxPort),
            new("--frontend-dir", "serve the pages with this built frontend directory", "DIR"),
        ],
        RunAsync);

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var file = given.Said("--config");
        var config = ConfigLoader.Load(file);
        if (file is null) config.Auth.Mode = "dev_token";
        if (given.Said("--host") is { } host) config.Server.Host = host;
        if (given.Has("--port")) config.Server.Port = given.Port("--port");
        if (given.Said("--host") is not null || given.Has("--port")) config.Server.AssumeListeningAddress();
        var frontend = given.Said("--frontend-dir");
        if (frontend is not null && !Directory.Exists(frontend)) throw new InvalidOperationException("no frontend in " + frontend);
        var stopped = Root.StoppedAsync();
        // The async factory owns a control-plane engine, so runtime graphical
        // targets follow control_plane.backend: sqlite keeps them across
        // restarts, memory behaves as before. The engine is ours to dispose.
        var (server, devToken, engine) = await ServerFactory.CreateFromConfigAsync(config, Root.Version, frontend).ConfigureAwait(false);
        try
        {
            await using (server)
            {
                await server.StartAsync().ConfigureAwait(false);
                if (config.Server.Port == 0)
                {
                    config.Server.Port = new Uri(server.BaseAddress!).Port;
                    if (!config.Server.NamesPublicAddress) config.Server.AssumeListeningAddress();
                }

                // Not on standard output, which is for what a command was asked for.
                e.WriteLine($"uterm server listening on {server.BaseAddress}");
                // A server with the websocket auth gate switched off must say so. The
                // variable mints an admin principal for browser sockets, and until now
                // a server running that way was indistinguishable in its output from a
                // normal one: the only safeguard was a comment telling operators not
                // to set it.
                if (string.Equals(Environment.GetEnvironmentVariable("UTERM_TEST_MODE"), "1", StringComparison.Ordinal)) e.WriteLine(TestModeBanner.Warning);
                // Never the token itself: this output ends up in logs.
                if (!string.IsNullOrEmpty(devToken)) e.WriteLine($"development token in {DevIdp.ResolvedTokenPath(null)}");
                e.Flush();
                await stopped.ConfigureAwait(false);
                await server.StopAsync().ConfigureAwait(false);
            }
        }
        finally
        {
            // Closes the connection so SQLite checkpoints its WAL; without this
            // the database file is left incomplete for the next process.
            await engine.CloseAsync(CancellationToken.None).ConfigureAwait(false);
        }

        return 0;
    }
}
