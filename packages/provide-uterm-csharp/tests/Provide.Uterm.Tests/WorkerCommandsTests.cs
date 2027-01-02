//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;
using Provide.Uterm.Cli;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.Tests.Cli;
using Provide.Uterm.Worker;

namespace Provide.Uterm.Tests;

// An attachment opens the process's standard descriptors directly. Run alone
// and restore them even if the assertion that is exercising the terminal fails.
[Collection("UTERM_TEST_MODE")]
public sealed class WorkerCommandsTests
{
    private static async Task<(int Status, string Error)> Run(params string[] args)
    {
        using var error = new StringWriter();
        var status = await Root.ExecuteAsync(args, TextWriter.Null, error).WaitAsync(RunningCommand.Soon);
        return (status, error.ToString());
    }

    [Fact]
    public async Task Rejects_incomplete_sizes_and_ambiguous_environment_overrides()
    {
        foreach (var option in new[] { "--cols", "--rows" })
        {
            var (status, error) = await Run("attach", "--socket", "unused", option, "22");
            Assert.Equal(2, status);
            Assert.Contains("--cols and --rows must be specified together", error);
        }

        foreach (var bad in new[] { "=empty", "MISSING", "A=twice" })
        {
            var (status, error) = await Run("worker", "--id", "w", "--socket", "unused",
                "--env", "A=once", "--env", bad, "--", "unused");
            Assert.Equal(2, status);
            Assert.Contains("distinct --env", error);
        }

        var token = await Run("worker", "--id", "w", "--socket", "unused", "--token-file", "unused", "--", "unused");
        Assert.Equal(2, token.Status);
        Assert.Contains("--token-file requires --server", token.Error);
    }

    [Theory]
    [InlineData("--foreground")]
    [InlineData("--background")]
    public async Task Worker_rejects_non_rgb_palette_settings_before_spawn(string option)
    {
        var (status, error) = await Run("worker", "--id", "w", "--socket", "unused", option, "blue", "--", "unused");
        Assert.Equal(1, status);
        Assert.Contains("#RRGGBB", error);
    }

    [Fact]
    public async Task Worker_reads_only_one_printable_token_before_validating_the_child_directory()
    {
        if (!NativeUnixPty.IsSupported) return;
        var directory = PrivateDirectory();
        try
        {
            var token = Path.Combine(directory, "token");
            // The invalid working directory stops the command before spawn or hub access.
            async Task Check(string reason)
            {
                var (status, error) = await Run("worker", "--id", "w", "--socket", "unused",
                    "--server", "https://example.invalid", "--token-file", token, "--cwd", "relative", "--", "unused");
                Assert.Equal(1, status);
                Assert.Contains(reason, error);
                Assert.DoesNotContain("fixture", error);
            }

            await Check("invalid worker token file");
            foreach (var value in new[] { "fixture", "fixture\n", "fixture\r\n", new string('x', 8192) + "\r\n" })
            {
                await File.WriteAllTextAsync(token, value);
                await Check("absolute working directory");
            }
            foreach (var value in new[] { "fixture\n\n", "", "two words", new string('x', 8193) })
            {
                await File.WriteAllTextAsync(token, value);
                await Check("invalid worker token" + Environment.NewLine);
            }
            foreach (var value in new[] { "fixtureλ", new string('x', 8195) })
            {
                await File.WriteAllTextAsync(token, value);
                await Check("invalid worker token file");
            }
        }
        finally { Directory.Delete(directory, recursive: true); }
    }

    [Fact]
    public async Task Worker_passes_the_requested_grid_directory_and_each_environment_value_to_the_program()
    {
        if (!NativeUnixPty.IsSupported) return;
        var directory = PrivateDirectory();
        try
        {
            var path = Path.Combine(directory, "w");
            var (status, error) = await Run("worker", "--env", "FIRST=value=1", "--id", "app", "--rows", "29",
                "--cwd", directory, "--socket", path, "--env", "SECOND=2", "--cols", "91", "--",
                "/bin/sh", "-c", "printf '%s:%s\\n' \"$FIRST\" \"$SECOND\" > result; stty size >> result");
            Assert.Equal("", error);
            Assert.Equal(0, status);
            Assert.Equal(new[] { "value=1:2", "29 91" }, await File.ReadAllLinesAsync(Path.Combine(directory, "result")));
            Assert.Equal(UnixFiles.NotFound, UnixFiles.Look(path).Error);
        }
        finally { Directory.Delete(directory, recursive: true); }
    }

    [Fact]
    public async Task Attach_reads_redirected_input_until_eof_without_closing_the_program()
    {
        if (!NativeUnixPty.IsSupported) return;
        using var deadline = new CancellationTokenSource(RunningCommand.Soon);
        var ct = deadline.Token;
        var directory = PrivateDirectory();
        var path = Path.Combine(directory, "w");
        var worker = new PersistentWorker("pipe", path, ["/bin/sh", "-c", "read a; printf 'received:%s' \"$a\"; read b"]);
        var running = worker.RunAsync(ct);
        try
        {
            await worker.Ready.WaitAsync(ct);
            var inputFile = Path.Combine(directory, "input");
            await File.WriteAllTextAsync(inputFile, "piped\n", ct);
            using var input = File.OpenRead(inputFile);
            using var terminal = OwnTerminal.Open();
            using (new SavedDescriptor(0, input.SafeFileHandle.DangerousGetHandle().ToInt32()))
            using (new SavedDescriptor(1, terminal.ProgramDescriptor))
                Assert.Equal((0, ""), await Run("attach", "--socket", path).WaitAsync(ct));

            while (worker.Attached || !worker.Snapshot().Screen.Contains("received:piped", StringComparison.Ordinal))
                await Task.Delay(5, ct);
            Assert.False(running.IsCompleted);
            await worker.SendAsync("end\n", ct);
            await running.WaitAsync(ct);
        }
        finally
        {
            await worker.ShutdownAsync();
            Directory.Delete(directory, recursive: true);
        }
    }

    [DllImport("libc")]
    private static extern int raise(int signal);

    [Theory]
    [InlineData(false, 93, 27)]
    [InlineData(true, 101, 31)]
    public async Task Attach_sizes_the_pty_answers_locally_and_detaches_without_stopping_the_worker(
        bool explicitSize, int cols, int rows)
    {
        if (!NativeUnixPty.IsSupported) return;
        using var deadline = new CancellationTokenSource(RunningCommand.Soon);
        var ct = deadline.Token;
        var directory = PrivateDirectory();
        var path = Path.Combine(directory, "w");
        var worker = new PersistentWorker("app", path, ["/bin/sh", "-c", "printf READY; read a; printf 'GOT:%s' \"$a\"; read b"]);
        var running = worker.RunAsync(ct);
        try
        {
            await worker.Ready.WaitAsync(ct);
            using var terminal = OwnTerminal.Open(93, 27);
            using (var input = new SavedDescriptor(0, terminal.ProgramDescriptor))
            using (var output = new SavedDescriptor(1, terminal.ProgramDescriptor))
            {
                string[] size = explicitSize ? ["--cols", "101", "--rows", "31"] : [];
                var attach = Run(["attach", "--socket", path, .. size]);
                // OwnTerminal only records bytes and never answers capability queries.
                await terminal.UntilShownAsync("READY").WaitAsync(TimeSpan.FromSeconds(3), ct);
                Assert.DoesNotContain("\x1b]11;?", terminal.Shown);
                Assert.DoesNotContain("\x1b[6n", terminal.Shown);
                while (worker.Snapshot() is var screen && (screen.Cols != cols || screen.Rows != rows))
                    await Task.Delay(5, ct);

                var question = worker.PromptAsync("Choose?", RunningCommand.Soon, ct);
                await terminal.UntilShownAsync("Choose?");
                await terminal.TypeAsync("y");
                Assert.Equal("y", await question);
                terminal.Forget();
                await worker.SendAsync("host\n", ct);
                await terminal.UntilShownAsync("GOT:host");
                Assert.DoesNotContain("Choose?", worker.Snapshot().Screen);
                if (RuntimeInformation.ProcessArchitecture is Architecture.X64 or Architecture.Arm64)
                {
                    // A pseudo-terminal created by openpty has no foreground process group.
                    // Notify this test process of the changed size as its terminal normally would.
                    terminal.Resize(89, 30);
                    const int sigwinch = 28; // macOS and Linux on x64 and arm64
                    Assert.Equal(0, raise(sigwinch));
                    while (worker.Snapshot() is var resized && (resized.Cols != 89 || resized.Rows != 30))
                        await Task.Delay(5, ct);
                }

                await terminal.TypeAsync("local\u001d");
                Assert.Equal((0, ""), await attach.WaitAsync(ct));
                Assert.True(terminal.IsAsBefore());
            }
            while (worker.Attached) await Task.Delay(5, ct);
            Assert.False(running.IsCompleted);
            await worker.SendAsync("\n", ct);
            await running.WaitAsync(ct);
        }
        finally
        {
            await worker.ShutdownAsync();
            Directory.Delete(directory, recursive: true);
        }
    }

    private static string PrivateDirectory()
    {
        var path = Path.Combine(Environment.GetEnvironmentVariable("TMPDIR") ?? Path.GetTempPath(), Path.GetRandomFileName());
        Assert.Equal(0, UnixFiles.MakeDirectory(path));
        return path;
    }

    private sealed class SavedDescriptor : IDisposable
    {
        private readonly int _target;
        private readonly int _saved;

        internal SavedDescriptor(int target, int replacement)
        {
            _target = target;
            _saved = dup(target);
            Assert.True(_saved >= 0);
            if (dup2(replacement, target) == target) return;
            _ = close(_saved);
            throw new IOException("Could not connect the test terminal.");
        }

        public void Dispose()
        {
            var restored = dup2(_saved, _target);
            _ = close(_saved);
            Assert.Equal(_target, restored);
        }

        [DllImport("libc")]
        private static extern int dup(int fd);
        [DllImport("libc")]
        private static extern int dup2(int from, int to);
        [DllImport("libc")]
        private static extern int close(int fd);
    }
}
