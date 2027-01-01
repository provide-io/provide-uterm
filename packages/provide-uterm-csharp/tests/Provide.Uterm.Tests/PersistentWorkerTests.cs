//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Cli;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Platform;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Worker;

namespace Provide.Uterm.Tests;

public sealed class PersistentWorkerTests
{
    [Theory]
    [InlineData("", 1, "worker is busy or unavailable")]
    [InlineData("screen", 0, "worker disconnected (program ended or viewer fell behind)")]
    public async Task Attach_reports_remote_eof_on_stderr(string repaint, int expectedCode, string message)
    {
        using var stream = new MemoryStream(Encoding.UTF8.GetBytes(repaint));
        using var display = new MemoryStream();
        using var error = new StringWriter();
        var readInput = false;
        Task Keys(CancellationToken token)
        {
            readInput = true;
            return Task.Delay(Timeout.Infinite, token);
        }
        var result = await WorkerCommands.AttachStreamsAsync(stream, display, error, Keys);
        Assert.Equal(expectedCode, result);
        Assert.Equal(repaint, Encoding.UTF8.GetString(display.ToArray()));
        Assert.Equal(message + Environment.NewLine, error.ToString());
        if (repaint.Length == 0) Assert.False(readInput);
    }

    [Fact]
    public async Task Only_a_marked_dead_workers_socket_is_recovered()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        try
        {
            var path = Path.Combine(home, "s");
            var alias = path + ".u";
            using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(8));
            using (var live = new Socket(AddressFamily.Unix, SocketType.Stream, ProtocolType.Unspecified))
            {
                live.Bind(new UnixDomainSocketEndPoint(alias));
                live.Listen(2);
                File.SetUnixFileMode(alias, UnixFileMode.UserRead | UnixFileMode.UserWrite);
                File.Move(SocketOwnership.Track(alias), path);
                var worker = new PersistentWorker("busy", path, ["/usr/bin/true"]);
                await Assert.ThrowsAsync<IOException>(() => worker.RunAsync(deadline.Token));
                var owner = SocketOwnership.Track(path);
                await SocketOwnership.RecoverAsync(path, deadline.Token);
                Assert.True(UnixFiles.Look(owner).Found.IsSocket);
                File.Move(owner, path + ".uterm-v1-2147483647-" + new string('a', 32));
                await SocketOwnership.RecoverAsync(path, deadline.Token);
                Assert.True(UnixFiles.Look(path).Found.IsSocket);
            }
            await new PersistentWorker("replacement", path, ["/usr/bin/true"]).RunAsync(deadline.Token);
            Assert.Empty(Directory.EnumerateFileSystemEntries(home));
        }
        finally { Directory.Delete(home, recursive: true); }
    }

    [Fact]
    public async Task Requires_arguments_before_starting()
    {
        foreach (string[] args in new string[][]
        {
            ["worker", "--socket", "p", "--id", "one"],
            ["worker", "--socket", "p", "--id", "one", "--token-file", "file", "--", "app"],
            ["worker", "--socket", "p", "--id", "one", "--token", "invalid", "--", "app"],
            ["attach"],
            ["attach", "--id", "one", "--socket", "p"],
        })
            Assert.Equal(2, await Root.ExecuteAsync(args, TextWriter.Null, TextWriter.Null));
    }

    [Fact]
    public void Options_and_resize_frames_are_validated_before_opening_the_socket()
    {
        const string path = "/unused";
        Assert.Throws<ArgumentException>(() => new PersistentWorker("../", path, ["sh"]));
        Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, []));
        Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, ["sh"], "https://example.test/?q"));
        Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, ["sh"], "https://example.test/", "bad token"));
        Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, ["sh"], cwd: "relative"));
        Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, ["sh"],
            env: new Dictionary<string, string> { ["a=b"] = "invalid" }));
        Assert.Throws<ArgumentException>(() => PersistentWorker.ResizeFrame(0, 24));
        Assert.Throws<ArgumentException>(() => PersistentWorker.ResizeFrame(80, 257));
        Assert.Equal(new byte[] { 0x1d, 0x52, 2, 0, 1, 0 }, PersistentWorker.ResizeFrame(512, 256));
        if (OperatingSystem.IsWindows())
            Assert.Throws<PlatformNotSupportedException>(() => new PersistentWorker("a", path, ["sh"]));
    }

    [Fact]
    public async Task Rejects_unsafe_paths_or_arguments_and_preserves_existing_files()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        try
        {
            var path = Path.Combine(home, "s");
            Assert.Throws<ArgumentException>(() => new PersistentWorker("a", "not-a-path", ["sh"]));
            Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path + new string('x', 101), ["sh"]));
            File.SetUnixFileMode(home, (UnixFileMode)0x1ed);
            Assert.Throws<ArgumentException>(() => new PersistentWorker("a", path, ["sh"]));
            File.SetUnixFileMode(home, (UnixFileMode)0x1c0);
            await File.WriteAllTextAsync(path, "other");
            await Assert.ThrowsAsync<ArgumentException>(() => PersistentWorker.AttachAsync(path));
            var worker = new PersistentWorker("one", path, ["sh"]);
            await worker.ShutdownAsync();
            await Assert.ThrowsAsync<ArgumentException>(() => worker.SendAsync(new byte[65537]));
            await Assert.ThrowsAsync<ArgumentOutOfRangeException>(() => worker.PromptAsync("Key?", TimeSpan.Zero));
            await Assert.ThrowsAsync<IOException>(() => worker.RunAsync());
            Assert.Equal("other", await File.ReadAllTextAsync(path));
        }
        finally { Directory.Delete(home, recursive: true); }
    }

    [Fact]
    public async Task Cancellation_reaps_the_program_and_preserves_a_replaced_path()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        using var end = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var worker = new PersistentWorker("one", path, ["/bin/sh", "-c", "read waiting"]);
        var running = worker.RunAsync(end.Token);
        try
        {
            if (running.IsCompleted) await running;
            await Assert.ThrowsAsync<InvalidOperationException>(() => worker.RunAsync());
            File.Delete(path);
            await File.WriteAllTextAsync(path, "mine");
            await end.CancelAsync();
            await running.WaitAsync(TimeSpan.FromSeconds(5));
            Assert.Equal("mine", await File.ReadAllTextAsync(path));
        }
        finally
        {
            await end.CancelAsync();
            await running;
            Directory.Delete(home, recursive: true);
        }
    }

    [Fact]
    public async Task Local_terminal_repaints_after_detach_and_closes_with_program()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        using var end = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var worker = new PersistentWorker("term-1", path, ["/bin/sh", "-c",
            "printf 'ready\\n'; read a; printf 'saved=%s\\n' \"$a\"; read b"]);
        var running = worker.RunAsync(end.Token);
        try
        {
            if (running.IsCompleted) await running;
            Assert.Equal(0x180, UnixFiles.Look(path).Found.Permissions);
            await using (var first = await PersistentWorker.AttachAsync(path, end.Token))
            {
                Assert.StartsWith("\x1b[2J", await Until(first, "ready", end.Token));
                await using var second = await PersistentWorker.AttachAsync(path, end.Token);
                Assert.Equal(0, await second.ReadAsync(new byte[1], end.Token));
                await first.WriteAsync("value\n"u8.ToArray(), end.Token);
                await Until(first, "saved=value", end.Token);
            }

            while (true)
            {
                await using var next = await PersistentWorker.AttachAsync(path, end.Token);
                var repaint = await Until(next, "saved=value", end.Token);
                if (repaint.Length == 0) continue;
                Assert.StartsWith("\x1b[2J", repaint);
                Assert.Contains("\r\n", repaint);
                await next.WriteAsync("done\n"u8.ToArray(), end.Token);
                break;
            }
            await running.WaitAsync(end.Token);
            Assert.Equal(UnixFiles.NotFound, UnixFiles.Look(path).Error);
        }
        finally
        {
            await end.CancelAsync();
            await running;
            Directory.Delete(home, recursive: true);
        }
    }

    [Fact]
    public void Local_protocol_handles_split_frames_and_never_reuses_the_answer()
    {
        using var client = new LocalAttachment();
        byte[] begin = [0x1d, (byte)'P', 0, 0, 0, 3, 0, 80, 0, 2, (byte)'Y', (byte)'?'];
        Assert.Empty(client.Display(begin.AsSpan(0, 9)));
        Assert.Contains("Y?", Encoding.UTF8.GetString(client.Display(begin.AsSpan(9))));
        Assert.True(client.TryReply("yes"u8, out var answer));
        Assert.Equal(new byte[] { 0x1d, (byte)'K', 0, 0, 0, 3, 1, (byte)'y' }, answer);
        Assert.True(client.TryReply("n"u8, out var ignored));
        Assert.Empty(ignored);
        Assert.Empty(client.Display([0x1d, (byte)'E', 0]));
        Assert.Equal(new byte[] { 0x1d }, client.Display([0, 0, 3, 0x1d, 0x1d]));
        Assert.False(client.TryReply("normal"u8, out _));
        Assert.Throws<IOException>(() => client.Display([0x1d, (byte)'?']));
    }

    [Fact]
    public void Local_prompt_rejects_invalid_dimensions_lengths_and_labels()
    {
        foreach (var (cols, length, label) in new (int, int, byte)[]
        {
            (1, 1, (byte)'Y'), (513, 1, (byte)'Y'), (80, 0, 0), (80, 2049, 0), (80, 1, 0xff), (80, 1, 0x1b),
        })
        {
            using var client = new LocalAttachment();
            byte[] request = [0x1d, (byte)'P', 0, 0, 0, 1, (byte)(cols >> 8), (byte)cols, (byte)(length >> 8), (byte)length, label];
            Assert.Empty(client.Display(request.AsSpan(0, 5)));
            var refusal = Assert.Throws<IOException>(() => client.Display(request.AsSpan(5)));
            Assert.Equal("invalid local prompt", refusal.Message);
            Assert.False(client.TryReply("x"u8, out _));
        }
    }

    [Fact]
    public async Task Prompt_timeout_restores_live_output_and_preserves_literal_control_bytes()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        using var deadline = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var ct = deadline.Token;
        var worker = new PersistentWorker("app", path, ["/bin/sh", "-c",
            "printf READY; read a; printf 'before\\035Pafter'; read b"]);
        var attached = new System.Collections.Concurrent.ConcurrentQueue<bool>();
        worker.AttachmentChanged += _ => throw new InvalidOperationException("observer failed");
        worker.AttachmentChanged += attached.Enqueue;
        var running = worker.RunAsync(ct);
        try
        {
            await worker.Ready.WaitAsync(ct);
            await using var stream = await PersistentWorker.AttachAsync(path, ct);
            using var client = new LocalAttachment();
            await Until(stream, "READY", ct);
            Assert.Null(await worker.PromptAsync("Continue?", TimeSpan.FromMilliseconds(50), ct));
            var restored = await Until(stream, "READY", ct);
            var display = Encoding.UTF8.GetString(client.Display(Encoding.UTF8.GetBytes(restored)));
            Assert.Contains("Continue?", display);
            Assert.Contains("READY", display);
            Assert.False(client.TryReply("x"u8, out _));
            await stream.WriteAsync("next\n"u8.ToArray(), ct);
            var output = await Until(stream, "after", ct);
            Assert.Contains("before\u001d\u001dPafter", output);
            Assert.Contains("before\u001dPafter", Encoding.UTF8.GetString(client.Display(Encoding.UTF8.GetBytes(output))));
            await worker.SendAsync("done\n", ct);
            await running.WaitAsync(ct);
            Assert.Equal(new[] { true, false }, attached.ToArray());
        }
        finally
        {
            await worker.ShutdownAsync();
            Directory.Delete(home, recursive: true);
        }
    }

    [Fact]
    public async Task A_prompt_is_local_and_ends_with_the_current_repaint()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(12));
        var ct = timeout.Token;
        var worker = new PersistentWorker("app", path, ["/bin/sh", "-c",
            "printf '\\033[?1049h\\033[?1006h\\033[?25l\\033[31mHELLO'; read a; printf 'got:%s' \"$a\"; read b; exit 17"]);
        var attached = new System.Collections.Concurrent.ConcurrentQueue<bool>();
        worker.AttachmentChanged += attached.Enqueue;
        var running = worker.RunAsync(ct);
        try
        {
            await worker.Ready.WaitAsync(ct);
            Assert.Null(await worker.PromptAsync("Choose?", TimeSpan.FromSeconds(1), ct));
            while (!worker.Snapshot().Screen.Contains("HELLO", StringComparison.Ordinal)) await Task.Delay(10, ct);
            await using var local = await PersistentWorker.AttachAsync(path, ct);
            using var client = new LocalAttachment();
            async Task<string> Read(string until)
            {
                var seen = new StringBuilder();
                var buffer = new byte[256];
                while (!seen.ToString().Contains(until, StringComparison.Ordinal))
                {
                    var count = await local.ReadAsync(buffer, ct);
                    Assert.NotEqual(0, count);
                    seen.Append(Encoding.UTF8.GetString(client.Display(buffer.AsSpan(0, count))));
                }
                return seen.ToString();
            }
            var paint = await Read("\x1b[?25l");
            Assert.Contains("\x1b[?1049h", paint);
            Assert.Contains("\x1b[?1006h", paint);
            Assert.Contains("HELLO", paint);
            var ask = worker.PromptAsync("Choose?", TimeSpan.FromSeconds(5), ct);
            await Read("Choose?");
            Assert.DoesNotContain("Choose?", worker.Snapshot().Screen);
            await worker.SendAsync("H\n", ct);
            while (!worker.Snapshot().Screen.Contains("got:H", StringComparison.Ordinal)) await Task.Delay(10, ct);
            Assert.True(client.TryReply("ynever-sent"u8, out var reply));
            await local.WriteAsync(reply.AsMemory(0, 3), ct);
            await local.WriteAsync(reply.AsMemory(3), ct);
            Assert.Equal("y", await ask);
            await Read("got:H");
            Assert.DoesNotContain("never-sent", worker.Snapshot().Screen);
            var second = worker.PromptAsync("Again?", TimeSpan.FromSeconds(5), ct);
            await Read("Again?");
            await local.WriteAsync(reply, ct);
            Assert.True(client.TryReply("\n"u8, out var cancel));
            await local.WriteAsync(cancel, ct);
            Assert.Null(await second);
            await Read("got:H");
            await worker.SendAsync("Q\n", ct);
            await running.WaitAsync(ct);
            Assert.Equal(17, worker.ExitCode);
            Assert.Equal(new[] { true, false }, attached.ToArray());
        }
        finally
        {
            await worker.ShutdownAsync();
            Directory.Delete(home, recursive: true);
        }
    }

    [Fact]
    public async Task Hub_sees_the_current_screen_and_its_request_id_after_resize()
    {
        if (OperatingSystem.IsWindows()) return;
        using var end = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var ct = end.Token;
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var hub = await LoopbackWsServer.StartAsync(async (socket, context) =>
        {
            try
            {
                Assert.Equal("Bearer demo", context.Request.Headers.Authorization.ToString());
                var decoder = new ControlFrameDecoder();
                var bytes = new byte[65536];

                async Task<Dictionary<string, object?>> NextAsync(string type)
                {
                    while (true)
                    {
                        var received = await socket.ReceiveAsync(bytes.AsMemory(), ct);
                        Assert.Equal(WebSocketMessageType.Text, received.MessageType);
                        foreach (var control in decoder.FeedBytes(bytes.AsSpan(0, received.Count)).OfType<ControlChunk>())
                        {
                            if (control.Control.GetValueOrDefault("type") as string == type) return control.Control;
                        }
                    }
                }

                async Task SendAsync(Dictionary<string, object?> message)
                {
                    var payload = Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(message));
                    await socket.SendAsync(payload.AsMemory(), WebSocketMessageType.Text, true, ct);
                }

                Assert.Equal("hijack", (await NextAsync("worker_hello"))["input_mode"]);
                Assert.Equal(80L, (await NextAsync("snapshot"))["cols"]);
                await SendAsync(new() { ["type"] = "resize", ["cols"] = 96, ["rows"] = 32 });
                await SendAsync(new() { ["type"] = "resize", ["cols"] = 9999, ["rows"] = 32 });
                await socket.SendAsync("check\n"u8.ToArray().AsMemory(), WebSocketMessageType.Text, true, ct);
                while (true)
                {
                    await SendAsync(new() { ["type"] = "snapshot_req", ["req_id"] = "r1" });
                    var snapshot = await NextAsync("snapshot");
                    Assert.Equal("r1", snapshot["req_id"]);
                    var cursor = Assert.IsType<Dictionary<string, object?>>(snapshot["cursor"]);
                    Assert.InRange(Assert.IsType<long>(cursor["x"]), 0L, 96L);
                    Assert.InRange(Assert.IsType<long>(cursor["y"]), 0L, 31L);
                    Assert.Equal(96L, snapshot["cols"]);
                    Assert.Equal(32L, snapshot["rows"]);
                    var ansi = Assert.IsType<string>(snapshot["ansi_repaint"]);
                    Assert.DoesNotContain("size=32 96", ansi);
                    Assert.Contains("\r\n", ansi);
                    if (snapshot["screen"] is string screen && screen.Contains("masked=32 96", StringComparison.Ordinal)) break;
                    await Task.Delay(25, ct);
                }
                done.TrySetResult();
                await socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "done", ct);
            }
            catch (Exception ex) { done.TrySetException(ex); }
        }, "/ws/worker/test/term");
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        var worker = new PersistentWorker("test", path, ["/bin/sh", "-c", "read a; printf 'size='; stty size; read b"],
            $"http://127.0.0.1:{hub.Port}", "demo", remoteFilter: text => text.Replace("size=", "masked=", StringComparison.Ordinal));
        var running = worker.RunAsync(ct);
        try
        {
            if (running.IsCompleted) await running;
            await done.Task.WaitAsync(ct);
            await using var local = await PersistentWorker.AttachAsync(path, ct);
            await Until(local, "size=32 96", ct);
            await local.WriteAsync("done\n"u8.ToArray(), ct);
            await running.WaitAsync(ct);
        }
        finally
        {
            await end.CancelAsync();
            await running;
            Directory.Delete(home, recursive: true);
        }
    }

    [Fact]
    public async Task Host_controls_do_not_take_an_attachment()
    {
        if (OperatingSystem.IsWindows()) return;
        var home = MakeDirectory();
        var path = Path.Combine(home, "s");
        using var end = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var ct = end.Token;
        var env = new Dictionary<string, string> { ["WORKER_CHECK"] = "configured" };
        var worker = new PersistentWorker("test", path, ["/bin/sh", "-c",
            "printf '%s:' \"$WORKER_CHECK\"; stty size; pwd; read a; stty size; read b; stty size; read c"],
            cols: 95, rows: 33, cwd: home, env: env, remoteFilter: _ => throw new InvalidOperationException());
        env.Clear();
        var running = worker.RunAsync(ct);
        try
        {
            async Task Shown(string text)
            {
                while (!worker.Snapshot().Screen.Contains(text, StringComparison.Ordinal))
                {
                    if (running.IsCompleted) { await running; throw new IOException("worker stopped early"); }
                    await Task.Delay(10, ct);
                }
            }

            await Shown("configured:33 95");
            await Shown(Path.GetFileName(home));
            Assert.False(worker.Attached);
            worker.Resize(92, 25);
            await worker.SendAsync("host\n", ct);
            await Shown("25 92");
            await using var local = await PersistentWorker.AttachAsync(path, ct);
            await Until(local, "25 92", ct);
            Assert.True(worker.Attached);
            var frame = PersistentWorker.ResizeFrame(96, 32);
            await local.WriteAsync(frame.AsMemory(0, 2), ct);
            await local.WriteAsync(frame.AsMemory(2), ct);
            await local.WriteAsync("local\n"u8.ToArray(), ct);
            await Shown("32 96");
            Assert.Equal(96, worker.Snapshot().Cols);
            await local.WriteAsync(new byte[] { 0x1d, 0x11 }, ct);
            while (worker.Attached) await Task.Delay(10, ct);
        }
        finally
        {
            await worker.ShutdownAsync().WaitAsync(TimeSpan.FromSeconds(5));
            await running;
            Directory.Delete(home, recursive: true);
        }
        await worker.ShutdownAsync();
        await Assert.ThrowsAsync<InvalidOperationException>(() => worker.SendAsync("closed"));
    }

    private static string MakeDirectory()
    {
        var root = Environment.GetEnvironmentVariable("TMPDIR") ?? Path.GetTempPath();
        var path = Path.Combine(root, Path.GetRandomFileName());
        Assert.Equal(0, UnixFiles.MakeDirectory(path));
        return path;
    }

    private static async Task<string> Until(Stream stream, string text, CancellationToken ct)
    {
        var bytes = new byte[65536];
        var held = 0;
        while (held < bytes.Length)
        {
            var count = await stream.ReadAsync(bytes.AsMemory(held), ct);
            if (count == 0 && held == 0) return "";
            Assert.True(count > 0);
            held += count;
            var result = Encoding.UTF8.GetString(bytes, 0, held);
            if (result.Contains(text, StringComparison.Ordinal)) return result;
        }
        throw new IOException("expected worker output missing");
    }
}
