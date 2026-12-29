//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Net.WebSockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.Transports;
using Provide.Uterm.TunnelClient;
using Agent = Provide.Uterm.TunnelClient.Client;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm watch</c>: the HTTP traffic of a tunnel, in a terminal. Port of <c>cli/watch.py</c>.</summary>
internal static partial class WatchCommand
{
    internal static readonly Command Spec = new(
        "watch",
        "TUI HTTP traffic viewer for tunnel sessions",
        "Connect to an existing tunnel and watch HTTP traffic in a terminal UI.",
        [
            new("TUNNEL", "tunnel ID or URL"),
            new("--server", "tunnel server URL", "URL", "-s"),
            new("--layout", "initial layout mode", Default: "horizontal", Choices: WatchModel.Layouts),
            new("--max-message-bytes", "maximum inbound WebSocket message in bytes (1 to 16777216)", Default: "1048576"),
            new("--token", "bearer token for auth", "TOKEN"),
            new("--token-file", "path to token file (default: ~/.uterm/session_token, but not for a link to another machine without --server)", "FILE"),
        ],
        RunAsync);

    /// <summary>The other screen, no cursor and no wrapping; and what was there before.</summary>
    private const string Enter = "\u001b[?1049h\u001b[?25l\u001b[?7l";

    private const string Leave = "\u001b[?7h\u001b[?25h\u001b[?1049l";

    private static readonly Dictionary<string, WatchKey> Keys = new()
    {
        ["q"] = WatchKey.Quit,
        ["\u0003"] = WatchKey.Quit,
        ["l"] = WatchKey.Layout,
        ["f"] = WatchKey.Filter,
        ["k"] = WatchKey.Up,
        ["\u001b[A"] = WatchKey.Up,
        ["\u001bOA"] = WatchKey.Up,
        ["j"] = WatchKey.Down,
        ["\u001b[B"] = WatchKey.Down,
        ["\u001bOB"] = WatchKey.Down,
        ["\r"] = WatchKey.Enter,
        ["\n"] = WatchKey.Enter,
        ["\u001b"] = WatchKey.Escape,
    };

    /// <summary>The routes a tunnel can appear in.</summary>
    [GeneratedRegex("/(?:app/(?:inspect|session|operator)/|s/)([a-zA-Z0-9_-]+)")]
    private static partial Regex TunnelInUrl();

    [GeneratedRegex("^[a-zA-Z0-9_-]+$")]
    private static partial Regex PlainId();

    /// <summary>A key, or a whole sequence of a terminal, so that no part of one is taken for a key.</summary>
    [GeneratedRegex(@"\x1b\[[^@-~]*(?:[@-~]|$)|\x1bO[\s\S]?|[\s\S]")]
    private static partial Regex Keystroke();

    /// <summary>The keys in what a terminal sent at once.</summary>
    internal static IEnumerable<WatchKey> KeysOf(string typed) => Keystroke().Matches(typed).Where(one => Keys.ContainsKey(one.Value)).Select(one => Keys[one.Value]);

    /// <summary>The tunnel that a link names; what is no link, or names none, as it is.</summary>
    internal static string TunnelOf(string value) =>
        value.Contains("://", StringComparison.Ordinal) && TunnelInUrl().Match(value.Split('?')[0]) is { Success: true } found ? found.Groups[1].Value : value;

    /// <summary>What is watched, and as whom.</summary>
    internal sealed record Target(string Id, string Url, string? Token, int MaxMessageBytes);

    internal static Target TargetOf(Given given)
    {
        if (!int.TryParse(given.Needed("--max-message-bytes"), NumberStyles.None, CultureInfo.InvariantCulture, out var limit)
            || limit is < 1 or > WebSocketTransport.MaxConfiguredBytes)
            throw new InvalidOperationException("--max-message-bytes must be an integer between 1 and 16777216");
        var tunnel = given.Needed("TUNNEL");
        var link = tunnel.Contains("://", StringComparison.Ordinal) && Uri.TryCreate(tunnel, UriKind.Absolute, out var url) ? url : null;
        var server = given.Said("--server") ?? link?.GetLeftPart(UriPartial.Authority)
            ?? throw new InvalidOperationException("--server is required when passing a bare tunnel ID");
        var id = TunnelOf(tunnel);
        // It becomes a part of an address.
        if (!PlainId().IsMatch(id)) throw new InvalidOperationException("TUNNEL names no tunnel");
        if (!Uri.TryCreate(server, UriKind.Absolute, out var at) || at.Scheme is not ("http" or "https"))
            throw new InvalidOperationException("the server must be an http:// or https:// URL");

        // A link may be anybody's. It gets this user's own token only when the user says so.
        var (token, file) = (given.Said("--token"), given.Said("--token-file"));
        var isTrusted = given.Said("--server") is not null || token is not null || file is not null || IsThisMachine(link!.Host);
        var origin = new UriBuilder(at) { Scheme = at.Scheme == "https" ? "wss" : "ws", UserName = "", Password = "" };
        return new(id, $"{origin.Uri.GetLeftPart(UriPartial.Path).TrimEnd('/')}/ws/browser/{id}/term", isTrusted ? TunnelRegistration.Token(token, file) : null, limit);
    }

    private static bool IsThisMachine(string host) =>
        host.Equals("localhost", StringComparison.OrdinalIgnoreCase)
        || (IPAddress.TryParse(host, out var address) && !address.IsIPv4MappedToIPv6 && IPAddress.IsLoopback(address));

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        var target = TargetOf(given);
        using var terminal = ShareCommand.OwnTerminal() ?? throw new InvalidOperationException("this has to be started in a terminal");
        var model = new WatchModel(target.Id, given.Needed("--layout"));
        using var over = new CancellationTokenSource();
        _ = Root.StoppedAsync().ContinueWith(_ => over.Cancel(), CancellationToken.None, TaskContinuationOptions.None, TaskScheduler.Default);
        using var changed = new SemaphoreSlim(1, 1);
        void Change(Action act)
        {
            lock (model) act();
            // One drawing shows all that has changed until then.
            if (changed.CurrentCount == 0) changed.Release();
        }

        using var resized = OsPlatform.IsWindows ? null : PosixSignalRegistration.Create(PosixSignal.SIGWINCH, _ => Change(() => { }));
        terminal.Start();
        terminal.Write(Encoding.UTF8.GetBytes(Enter));
        try
        {
            await Task.WhenAll(
                DrawAsync(terminal, model, changed, over.Token),
                TypeAsync(terminal, model, Change, over),
                FollowAsync(target, model, Change, over.Token)).ConfigureAwait(false);
        }
        finally
        {
            terminal.Write(Encoding.UTF8.GetBytes(Leave));
        }

        return 0;
    }

    private static async Task DrawAsync(LocalUnixTerminal terminal, WatchModel model, SemaphoreSlim changed, CancellationToken over)
    {
        try
        {
            while (true)
            {
                await changed.WaitAsync(over).ConfigureAwait(false);
                string screen;
                lock (model)
                {
                    (model.Columns, model.Rows) = terminal.Size();
                    screen = $"\u001b[H{string.Join("\r\n", WatchView.Render(model).Select(line => line + "\u001b[K"))}\u001b[J";
                }

                terminal.Write(Encoding.UTF8.GetBytes(screen));
            }
        }
        catch (OperationCanceledException)
        {
            // Over.
        }
    }

    private static async Task TypeAsync(LocalUnixTerminal terminal, WatchModel model, Action<Action> change, CancellationTokenSource over)
    {
        var buffer = new byte[256];
        try
        {
            while (!model.IsOver && await terminal.ReadAsync(buffer, over.Token).ConfigureAwait(false) is var count and > 0)
            {
                change(() =>
                {
                    foreach (var key in KeysOf(Encoding.Latin1.GetString(buffer, 0, count))) model.Press(key);
                });
            }
        }
        catch (OperationCanceledException)
        {
            // Over.
        }

        await over.CancelAsync().ConfigureAwait(false);
    }

    /// <summary>Follow the tunnel until it or the watching ends. Then whoever watches still wants to look at what there was.</summary>
    private static async Task FollowAsync(Target target, WatchModel model, Action<Action> change, CancellationToken over)
    {
        await using var tunnel = new Agent(target.Url, target.Token ?? "", target.MaxMessageBytes);
        var http = new HttpFrames();
        var trouble = "";
        try
        {
            await tunnel.ConnectAsync(over).ConfigureAwait(false);
            change(() => model.IsConnected = true);
            while (true)
            {
                var message = Encoding.UTF8.GetString(await tunnel.RecvMessageAsync(over).ConfigureAwait(false));
                change(() => http.Read(message).ForEach(model.Take));
            }
        }
        catch (SocketRefusedException refusal)
        {
            trouble = refusal.Message;
        }
        catch (WebSocketException error) when (!model.IsConnected)
        {
            trouble = (error.InnerException ?? error).Message;
        }
        catch (Exception error) when (Agent.IsEnd(error))
        {
            trouble = tunnel.WhyEnded;
        }

        if (!over.IsCancellationRequested) change(() => (model.IsConnected, model.Trouble) = (false, trouble));
    }
}
