//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.Versioning;
using System.Text;
using Provide.Uterm.Pty;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests.Pty;

/// <summary>What a program that runs on a terminal of ours says, to its last word.</summary>
public sealed class LastOutputTests
{
    [UnsupportedOSPlatform("windows")]
    private static async Task<(string Said, bool Connected)> RunAsync(string script, TimeSpan wait, int cols = 80, int rows = 25)
    {
        var file = Path.Combine(Path.GetTempPath(), $"uterm-{Guid.NewGuid():N}");
        await File.WriteAllTextAsync(file, "#!/bin/sh\n" + script + "\n");
        File.SetUnixFileMode(file, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        try
        {
            using var pty = new PtyTransport(file) { PreferNativePty = true };
            await pty.ConnectAsync("local", 0, new ConnectOptions { Cols = cols, Rows = rows });
            Assert.True(pty.IsNativePty);
            await Task.Delay(wait);
            var said = new List<byte>();
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (await pty.ReceiveAsync(4096, TimeSpan.FromSeconds(20), limit.Token) is { Length: > 0 } some) said.AddRange(some);
            return (Encoding.UTF8.GetString(said.ToArray()), pty.IsConnected());
        }
        finally
        {
            File.Delete(file);
        }
    }

    [Theory]
    [InlineData(0)]
    [InlineData(1500)] // macOS throws away what nobody has read 0.6 s after the end.
    public async Task A_program_that_ends_at_once_is_heard(int waitMs)
    {
        if (OperatingSystem.IsWindows()) return;
        if (OperatingSystem.IsWindows()) return;
        Assert.Equal(("the last word\r\n", false), await RunAsync("echo the last word", TimeSpan.FromMilliseconds(waitMs)));
    }

    /// <summary>A program that fails is no terminal that fails: it is not started once more without one.</summary>
    [Fact]
    public async Task It_runs_once()
    {
        if (OperatingSystem.IsWindows()) return;
        if (OperatingSystem.IsWindows()) return;
        var trace = Path.Combine(Path.GetTempPath(), $"uterm-{Guid.NewGuid():N}");
        try
        {
            await RunAsync($"echo x >> {trace}; exit 3", TimeSpan.Zero);
            Assert.Equal("x\n", await File.ReadAllTextAsync(trace));
        }
        finally
        {
            File.Delete(trace);
        }
    }

    [Fact]
    public async Task It_finds_its_size_and_no_echo_from_the_start()
    {
        if (OperatingSystem.IsWindows()) return;
        if (OperatingSystem.IsWindows()) return;
        var (said, _) = await RunAsync("stty size; stty -a | tr ' ;' '\\n\\n' | grep -x -e echo -e -echo", TimeSpan.Zero, 101, 37);
        Assert.Equal("37 101\r\n-echo\r\n", said);
    }

    [Fact]
    public async Task A_long_paste_to_a_program_that_reads_late_arrives_whole()
    {
        if (OperatingSystem.IsWindows()) return;
        if (OperatingSystem.IsWindows()) return;
        var file = Path.Combine(Path.GetTempPath(), $"uterm-{Guid.NewGuid():N}");
        await File.WriteAllTextAsync(file, "#!/bin/sh\nstty raw; echo ready; sleep 1; head -c 100000 | cksum\n");
        File.SetUnixFileMode(file, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        try
        {
            using var pty = new PtyTransport(file) { PreferNativePty = true };
            await pty.ConnectAsync("local", 0);
            var said = "";
            while (!said.Contains("ready", StringComparison.Ordinal)) said += Encoding.UTF8.GetString(await pty.ReceiveAsync(4096, TimeSpan.FromSeconds(10)));
            await pty.SendAsync(Encoding.ASCII.GetBytes(new string('x', 100_000)));
            while (await pty.ReceiveAsync(4096, TimeSpan.FromSeconds(20)) is { Length: > 0 } some) said += Encoding.UTF8.GetString(some);
            Assert.Contains(" 100000", said);
        }
        finally
        {
            File.Delete(file);
        }
    }
}
