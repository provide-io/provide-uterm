//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Pty;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Pty;

public sealed class SessionPtyTests
{
    private static async Task<System.Text.Json.JsonDocument> ShutdownCorpus()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "pty_shutdown.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing PTY shutdown corpus");
        return System.Text.Json.JsonDocument.Parse(await File.ReadAllTextAsync(Path.Combine(directory.FullName, "spec", "pty_shutdown.json")));
    }

    [Fact]
    public async Task A_background_writer_cannot_keep_an_exited_program_connected()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        using var corpus = await ShutdownCorpus();
        var writer = corpus.RootElement.GetProperty("background_writer");
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var term = NativeUnixPty.Spawn("/bin/sh", ["-c", Text(writer, "script")!], 80, 24, new Dictionary<string, string>());
        var expected = Text(writer, "output")!;
        var buffer = new byte[expected.Length];
        await term.ReadExactlyAsync(buffer, limit.Token);
        Assert.Equal(expected, System.Text.Encoding.ASCII.GetString(buffer));
        Assert.Equal(0, await term.ReadAsync(buffer, limit.Token));
        await term.EndAsync().WaitAsync(limit.Token);
    }

    [Fact]
    public async Task The_hangup_handler_can_finish_before_the_terminal_closes()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;
        using var corpus = await ShutdownCorpus();
        var row = corpus.RootElement;
        var file = Path.Combine(Path.GetTempPath(), Path.GetRandomFileName());
        try
        {
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            using var term = NativeUnixPty.Spawn("/bin/sh", ["-c", Text(row, "script")!, file], 80, 24, new Dictionary<string, string>());
            var ready = Text(row, "ready")!;
            var buffer = new byte[ready.Length];
            await term.ReadExactlyAsync(buffer, limit.Token);
            Assert.Equal(ready, System.Text.Encoding.ASCII.GetString(buffer));
            await term.EndAsync().WaitAsync(limit.Token);
            Assert.Equal(Text(row, "saved"), await File.ReadAllTextAsync(file, limit.Token));
        }
        finally
        {
            File.Delete(file);
        }
    }

    [Fact]
    public async Task Thirty_programs_leave_no_open_terminals_or_descriptors()
    {
        if (!(OperatingSystem.IsMacOS() || OperatingSystem.IsLinux())) return;

        static (int Descriptors, int Terminals) Count()
        {
            var directory = OperatingSystem.IsLinux() ? "/proc/self/fd" : "/dev/fd";
            var open = Directory.GetFileSystemEntries(directory).Select(Path.GetFileName)
                .Where(name => int.TryParse(name, out _)).Select(name => int.Parse(name!)).ToArray();
            return (open.Length, open.Count(LocalUnixTerminal.IsTerminal));
        }

        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        async Task EndAsync(bool interrupt)
        {
            using var term = NativeUnixPty.Spawn("/bin/sh", ["-c", interrupt ? "printf x; read x" : "printf x"], 80, 24, new Dictionary<string, string>());
            Assert.Equal(1, await term.ReadAsync(new byte[8], limit.Token));
            if (!interrupt) Assert.Equal(0, await term.ReadAsync(new byte[8], limit.Token));
            await term.EndAsync();
        }

        // Load the runtime support for each path before measuring it.
        await EndAsync(true);
        await EndAsync(false);
        // A shared host opens descriptors when it lazily loads assemblies. If that
        // happens during this sample, measure a new full set with the assemblies loaded.
        // Any increase in open terminals fails immediately, on every sample.
        _ = Count();
        for (var attempt = 0; ; attempt++)
        {
            var loaded = AppDomain.CurrentDomain.GetAssemblies().Length;
            var before = Count();
            for (var n = 0; n < 30; n++) await EndAsync(n % 2 == 0);
            var after = Count();
            Assert.Equal(before.Terminals, after.Terminals);
            if (attempt < 2 && AppDomain.CurrentDomain.GetAssemblies().Length != loaded) continue;
            Assert.True(after.Descriptors <= before.Descriptors, $"open descriptors before {before.Descriptors}, after {after.Descriptors}");
            break;
        }
    }

    private static Task<C100Server> StartAsync(string command, params string[] args) =>
        C100Server.StartAsync(new()
        {
            Configure = cfg =>
            {
                var session = cfg.Sessions[^1];
                session.ConnectorType = "pty";
                session.AutoStart = true;
                session.ConnectorConfig = new() { ["command"] = command, ["args"] = args };
            },
        });

    [Fact]
    public async Task Failed_program_start_is_permanent_and_explains_why()
    {
        if (OperatingSystem.IsWindows()) return;
        foreach (var row in Rows("sessionruntime_golden.json", "cannot_run", 2))
        {
            await using var server = await StartAsync(Text(row, "command")!);
            Assert.True(server.Deps.Registry.TryGetStatus(C100Server.Session, out var status));
            Assert.Equal(Text(row, "last_error"), status.LastError);
            Assert.False(status.Connected);
            Assert.NotNull(status.StoppedAt);
        }
    }

    [Fact]
    public async Task A_hosted_program_writes_to_a_real_terminal()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync("/bin/sh", "-c", "test -t 0 && printf 'hello 界🙂'; read -r answer");
        Assert.True(server.Deps.Registry.TryGetStatus(C100Server.Session, out var status));
        Assert.True(status.Connected, status.LastError);
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        while (server.Hub.Registry.Get(C100Server.Session)?.LastSnapshot?["screen"] as string != "hello 界🙂")
            await Task.Delay(10, limit.Token);
    }

    [Fact]
    public async Task A_local_program_receives_only_allowed_and_configured_settings_and_the_holders_input()
    {
        if (OperatingSystem.IsWindows()) return;
        var shell = new PtyConnector(new Dictionary<string, object?>
        {
            ["command"] = "/bin/sh",
            ["args"] = new[] { "-c", """
                read -r word
                test -z "${UTERM_DEV_TOKEN_PATH+set}" && printf '%s-%s' "$word" "$COLOUR"
                """ },
            ["env"] = new Dictionary<string, string> { ["COLOUR"] = "green" },
        });
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        await shell.OpenAsync(limit.Token);
        try
        {
            shell.HandleControl("pause");
            await shell.AnswerInputAsync("héllo\n", limit.Token);
            while (shell.IsConnected())
            {
                await shell.WaitForOutputAsync(limit.Token);
                shell.Poll();
            }

            Assert.Equal("héllo-green", shell.GetSnapshot()["screen"]);
        }
        finally
        {
            await shell.EndAsync();
        }
    }

    [Theory]
    [InlineData("password")]
    [InlineData("inject")]
    public void A_request_that_cannot_be_honoured_never_starts_the_program(string setting)
    {
        var config = new ProgramConfig(new Dictionary<string, object?> { ["command"] = "/bin/sh", [setting] = "yes" });
        Assert.Throws<NotSupportedException>(() => config.Start());
    }
}
