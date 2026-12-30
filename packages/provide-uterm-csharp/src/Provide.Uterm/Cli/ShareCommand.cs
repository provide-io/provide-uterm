//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Pty;
using Provide.Uterm.SshLogin;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm share</c>: others see a terminal and type at it. Port of <c>cli/share.py</c>.</summary>
internal static class ShareCommand
{
    internal static readonly Command Spec = new(
        "share",
        "share a terminal session via tunnel server",
        "Spawn a PTY (or attach to current TTY) and share via a remote tunnel.",
        [
            new("CMD", "command to run (default: $SHELL)", Kind: ArgumentKind.Rest),
            TunnelCommands.Server,
            TunnelCommands.Token,
            TunnelCommands.TokenFile,
            new("--attach", "attach to current TTY instead of spawning a new PTY", Kind: ArgumentKind.Switch),
            TunnelCommands.DisplayName("user@hostname"),
        ],
        RunAsync);

    /// <summary>The terminal of whoever runs this; null if there is none. Tests have their own.</summary>
    internal static Func<ILocalTerminal?> OwnTerminal { get; set; } = () => LocalUnixTerminal.IsTerminal(0) ? new LocalUnixTerminal() : null;

    private static async Task<int> RunAsync(Given given, TextWriter o, TextWriter e)
    {
        // All that can be wrong here is found before there is a tunnel.
        if (!NativeUnixPty.IsSupported) throw new InvalidOperationException("'uterm share' requires POSIX PTY support, unavailable on this platform");
        var isAttached = given.Has("--attach");
        if (isAttached && given.Rest.Count > 0) throw new UsageException("--attach shares this terminal and takes no command");
        var own = isAttached ? OwnTerminal() ?? throw new InvalidOperationException("standard input is no terminal") : null;
        var name = given.Said("--display-name") ?? TunnelRegistration.UserAtHost(Environment.GetEnvironmentVariable, Environment.MachineName);
        var stopped = Root.StoppedAsync();
        return await TunnelCommands.WithTunnelAsync(given, new("share", "terminal", name), stopped, e, async (tunnel, answer) =>
        {
            o.WriteLine("Sharing terminal session...");
            o.WriteLine($"  View:    {PlainText.WithoutControls(answer.ShareUrl)}");
            o.WriteLine($"  Control: {PlainText.WithoutControls(answer.ControlUrl)}");
            TunnelCommands.SayHowLong(answer, o);
            o.WriteLine();
            o.WriteLine("Connected. Press Ctrl+C to stop sharing.");
            o.Flush();
            await using ISharedTerminal terminal = own is null ? SpawnedTerminal.Start(given.Rest) : new AttachedTerminal(own);
            own?.Start();
            return await ShareBridge.RunAsync(tunnel, terminal, stopped).ConfigureAwait(false);
        }).ConfigureAwait(false);
    }
}
