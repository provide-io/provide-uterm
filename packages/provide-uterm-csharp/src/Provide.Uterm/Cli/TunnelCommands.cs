//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.Defaults;
using Provide.Uterm.Transports;
using Provide.Uterm.TunnelClient;
using Agent = Provide.Uterm.TunnelClient.Client;

namespace Provide.Uterm.Cli;

/// <summary>What <c>uterm share</c>, <c>tunnel</c> and <c>inspect</c> have in common: a tunnel at a server.</summary>
internal static class TunnelCommands
{
    internal static readonly Argument Server = new("--server", "CF worker / tunnel server URL", "URL", "-s", IsRequired: true);
    internal static readonly Argument Token = new("--token", "bearer token for API auth", "TOKEN");
    internal static readonly Argument TokenFile = new("--token-file", "path to token file (default: ~/.uterm/session_token)", "FILE");

    internal static Argument DisplayName(string usual) => new("--display-name", $"override display name (default: {usual})", "NAME");

    /// <summary>What is asked of a server, and by which command.</summary>
    internal sealed record Wanted(string By, string Type, string DisplayName, int? LocalPort = null);

    /// <summary>
    /// Register a tunnel, open it, and use it. Neither when the command is stopped before there
    /// is one.
    /// </summary>
    /// <param name="created">Is told of the tunnel as soon as there is one, before it is opened.</param>
    /// <param name="use">Says whether it was the server that has ended the tunnel.</param>
    internal static async Task<int> WithTunnelAsync(
        Given given, Wanted wanted, Task stopped, TextWriter e, Func<Agent, TunnelAnswer, Task<bool>> use, Action<TunnelAnswer>? created = null)
    {
        using var stop = new CancellationTokenSource();
        var stopping = stopped.ContinueWith(_ => stop.Cancel(), CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
        TunnelAnswer answer;
        Agent tunnel;
        try
        {
            var token = TunnelRegistration.Token(given.Text(Token.Name), given.Text(TokenFile.Name));
            answer = await TunnelRegistration.CreateAsync(
                given.Needed(Server.Name), wanted.By, wanted.Type, wanted.DisplayName, token, wanted.LocalPort, stop.Token).ConfigureAwait(false);
            created?.Invoke(answer);
            if (answer.Endpoint.Length == 0) throw new InvalidOperationException("server response missing ws_endpoint");
            tunnel = new Agent(answer.Endpoint, answer.WorkerToken);
            await tunnel.ConnectAsync(stop.Token).ConfigureAwait(false);
        }
        catch (Exception) when (stop.IsCancellationRequested)
        {
            return 0;
        }
        catch (SocketRefusedException refusal)
        {
            throw new InvalidOperationException($"the server does not open the tunnel: {refusal.Message}", refusal);
        }
        catch (Exception error) when (error is WebSocketException or OperationCanceledException or UriFormatException or ArgumentException)
        {
            // Where the tunnel is does not concern anybody, and may hold a secret.
            throw new InvalidOperationException("the server does not open the tunnel", error);
        }

        await using (tunnel)
        {
            if (!await use(tunnel, answer).ConfigureAwait(false)) return 0;
            e.WriteLine("error: the server has ended the tunnel" + (tunnel.WhyEnded is { Length: > 0 } why ? ": " + why : ""));
            return 1;
        }
    }

    /// <summary>Until when the links are good, if the server has said it.</summary>
    internal static void SayHowLong(TunnelAnswer answer, TextWriter o)
    {
        if (answer.HowLong(TimeZoneInfo.Local) is { } line) o.WriteLine(line);
    }
}
