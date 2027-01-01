//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Cli;

/// <summary>
/// The <c>uterm</c> program: the commands of the reference, with its options, refusals and exit
/// codes. Each command says itself what it takes; <see cref="CommandLine"/> reads it.
/// </summary>
public static class Root
{
    public static string Version => PackageVersion.Current;

    /// <summary>All there is, in the order of the reference.</summary>
    internal static readonly Command Tree = new(
        "uterm",
        "",
        "Bidirectional WebSocket terminal proxy for BBS/telnet servers.",
        [new("--version", "show the version and exit", Short: "-V", Kind: ArgumentKind.Switch)],
        Actions:
        [
            ServerCommand.Spec,
            ShareCommand.Spec,
            TunnelCommand.Spec,
            InspectCommand.Spec,
            WatchCommand.Spec,
            SshCommands.Gateway,
            SshCommands.SshKey,
            ProxyCommand.Spec,
            ListenCommand.Spec,
            AuditCommand.Spec,
            DoctorCommand.Spec,
            McpConfigCommand.Spec,
            OpenCommand.Spec,
            WorkerCommands.Worker,
            WorkerCommands.Attach,
        ])
    {
        ActionName = "COMMAND",
    };

    public static int Execute(string[] args, TextWriter? outWriter = null, TextWriter? errWriter = null) =>
        ExecuteAsync(args, outWriter, errWriter).GetAwaiter().GetResult();

    /// <summary>Run what is asked for: 0 if it went well, 1 if it did not, 2 if it was not asked for as it has to be.</summary>
    public static async Task<int> ExecuteAsync(string[] args, TextWriter? outWriter = null, TextWriter? errWriter = null)
    {
        outWriter ??= Console.Out;
        errWriter ??= Console.Error;
        if (args is ["-V" or "--version", ..])
        {
            outWriter.WriteLine($"uterm {Version} (C#)");
            return 0;
        }

        var (command, name, own) = CommandLine.Find(Tree, args);
        try
        {
            if (CommandLine.Read(command, own) is { } given) return await command.Body!(given, outWriter, errWriter).ConfigureAwait(false);
            outWriter.WriteLine(CommandLine.HelpOf(command, name));
            return 0;
        }
        catch (UsageException error)
        {
            errWriter.WriteLine(CommandLine.Usage(command, name));
            errWriter.WriteLine($"{name}: error: {error.Message}");
            return 2;
        }
        catch (Exception error)
        {
            errWriter.WriteLine("error: " + error.Message);
            return 1;
        }
    }

    /// <summary>Returns when somebody wants the program to end. Tests have their own.</summary>
    internal static Action WaitForCancel { get; set; } = Platform.ConsoleCancel.WaitForStop;

    /// <summary>Done when somebody wants the program to end.</summary>
    internal static Task StoppedAsync() => Task.Run(WaitForCancel);
}
