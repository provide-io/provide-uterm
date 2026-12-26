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
    [InlineData("run_as")]
    [InlineData("run_as_uid")]
    [InlineData("username")]
    [InlineData("inject")]
    public void A_request_that_cannot_be_honoured_never_starts_the_program(string setting)
    {
        var config = new ProgramConfig(new Dictionary<string, object?> { ["command"] = "/bin/sh", [setting] = "yes" });
        Assert.Throws<NotSupportedException>(() => config.Start());
    }
}
