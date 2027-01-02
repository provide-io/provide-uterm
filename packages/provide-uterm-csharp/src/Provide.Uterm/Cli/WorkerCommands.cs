//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;
using System.Text;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;
using Provide.Uterm.Worker;

namespace Provide.Uterm.Cli;

internal static class WorkerCommands
{
    private static readonly Argument SocketPath = new("--socket", "private Unix socket path", "PATH", IsRequired: true);

    private static readonly Argument Cols = new("--cols", "initial columns", "N", Kind: ArgumentKind.Whole, Least: 1, Most: 512);
    private static readonly Argument Rows = new("--rows", "initial rows", "N", Kind: ArgumentKind.Whole, Least: 1, Most: 256);

    internal static readonly Command Worker = new(
        "worker", "run a persistent terminal worker", "Run a program on a persistent terminal with optional hub access.",
        [
            new("--id", "worker identifier", "NAME", IsRequired: true),
            SocketPath,
            new("--server", "hub URL", "URL"),
            new("--token-file", "worker bearer token file", "FILE"),
            Cols with { Default = "80" },
            Rows with { Default = "24" },
            new("--foreground", "foreground colour reported to the child", "#RRGGBB"),
            new("--background", "background colour reported to the child", "#RRGGBB"),
            new("--cwd", "absolute child working directory", "PATH"),
            new("--env", "override a child environment variable", "NAME=value", Repeatable: true),
            new("CMD", "command and arguments", Kind: ArgumentKind.Rest, IsRequired: true),
        ], RunAsync);

    internal static readonly Command Attach = new(
        "attach", "attach to a local terminal worker", "Attach directly to a worker. Press Ctrl+] to detach.",
        [SocketPath, Cols, Rows], AttachAsync);

    private static string ReadToken(string path)
    {
        if (!NativeUnixPty.IsSupported) throw new PlatformNotSupportedException("local workers require Unix");
        var (handle, error) = UnixFiles.OpenToRead(path);
        using var opened = handle;
        if (error != 0 || !UnixFiles.Look(handle).Found.IsRegular) throw new ArgumentException("invalid worker token file");
        using var file = new FileStream(handle, FileAccess.Read);
        var bytes = new byte[8195];
        var count = file.ReadAtLeast(bytes, bytes.Length, throwOnEndOfStream: false);
        if (count == bytes.Length || !Ascii.IsValid(bytes.AsSpan(0, count))) throw new ArgumentException("invalid worker token file");
        // Remove one line ending only. Worker validation rejects any remaining controls.
        if (count > 0 && bytes[count - 1] == '\n')
        {
            count--;
            if (count > 0 && bytes[count - 1] == '\r') count--;
        }
        return Encoding.ASCII.GetString(bytes, 0, count);
    }

    private static async Task<int> RunAsync(Given given, TextWriter output, TextWriter error)
    {
        if (given.Rest.Count == 0) throw new UsageException("worker requires a command");
        if (given.Has("--token-file") && !given.Has("--server")) throw new UsageException("--token-file requires --server");
        var env = new Dictionary<string, string>(StringComparer.Ordinal);
        foreach (var assignment in given.Repeated.GetValueOrDefault("--env") ?? [])
        {
            var split = assignment.IndexOf('=');
            if (split < 1 || !env.TryAdd(assignment[..split], assignment[(split + 1)..]))
                throw new UsageException("expected distinct --env NAME=value assignments");
        }
        var worker = new PersistentWorker(given.Needed("--id"), given.Needed("--socket"), given.Rest, given.Text("--server"),
            given.Text("--token-file") is { } file ? ReadToken(file) : null,
            (int)given.Whole("--cols"), (int)given.Whole("--rows"), given.Text("--cwd"), env,
            foreground: given.Text("--foreground"), background: given.Text("--background"));
        using var stop = new CancellationTokenSource();
        void Stop(PosixSignalContext signal)
        {
            signal.Cancel = true;
            stop.Cancel();
        }
        using var interrupt = PosixSignalRegistration.Create(PosixSignal.SIGINT, Stop);
        using var terminate = PosixSignalRegistration.Create(PosixSignal.SIGTERM, Stop);
        await worker.RunAsync(stop.Token).ConfigureAwait(false);
        return 0;
    }

    private static async Task<int> AttachAsync(Given given, TextWriter output, TextWriter error)
    {
        if (given.Has("--cols") != given.Has("--rows")) throw new UsageException("--cols and --rows must be specified together");
        using var stream = await PersistentWorker.AttachAsync(given.Needed("--socket")).ConfigureAwait(false);
        using var terminal = LocalUnixTerminal.IsTerminal(0) ? new LocalUnixTerminal() : null;
        terminal?.Start();
        var keyboard = terminal is null ? Console.OpenStandardInput() : null;
        var display = Console.OpenStandardOutput();

        using var attachment = new LocalAttachment();

        async Task TypeAsync(CancellationToken token)
        {
            if (given.Has("--cols"))
                await stream.WriteAsync(PersistentWorker.ResizeFrame((int)given.Whole("--cols"), (int)given.Whole("--rows")), token).ConfigureAwait(false);
            if (terminal is null || OperatingSystem.IsWindows())
            {
                await KeysAsync(token).ConfigureAwait(false);
                return;
            }

            using var stop = CancellationTokenSource.CreateLinkedTokenSource(token);
            var changes = System.Threading.Channels.Channel.CreateBounded<bool>(1);
            using var watch = PosixSignalRegistration.Create(PosixSignal.SIGWINCH, _ => changes.Writer.TryWrite(true));
            if (!given.Has("--cols")) await SizeAsync(stop.Token).ConfigureAwait(false);
            var typing = KeysAsync(stop.Token);
            try
            {
                while (!typing.IsCompleted)
                {
                    var resize = changes.Reader.ReadAsync(stop.Token).AsTask();
                    if (await Task.WhenAny(resize, typing).ConfigureAwait(false) == typing) break;
                    await resize.ConfigureAwait(false);
                    await SizeAsync(stop.Token).ConfigureAwait(false);
                }
            }
            finally
            {
                await stop.CancelAsync().ConfigureAwait(false);
                await typing.ConfigureAwait(false);
            }
        }

        using var writes = new SemaphoreSlim(1);
        async Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken token)
        {
            await writes.WaitAsync(token).ConfigureAwait(false);
            try { await stream.WriteAsync(data, token).ConfigureAwait(false); }
            finally { writes.Release(); }
        }

        async Task SizeAsync(CancellationToken token)
        {
            var (cols, rows) = terminal!.Size();
            await WriteAsync(PersistentWorker.ResizeFrame(Math.Clamp(cols, 1, 512), Math.Clamp(rows, 1, 256)), token).ConfigureAwait(false);
        }

        async Task KeysAsync(CancellationToken token)
        {
            var buffer = new byte[4096];
            while (true)
            {
                var read = terminal is null
                    ? await keyboard!.ReadAsync(buffer, token).AsTask().WaitAsync(token).ConfigureAwait(false)
                    : await terminal.ReadAsync(buffer, token).ConfigureAwait(false);
                if (read == 0) return;
                if (attachment.TryReply(buffer.AsSpan(0, read), out var reply))
                {
                    if (reply.Length != 0) await WriteAsync(reply, token).ConfigureAwait(false);
                    continue;
                }
                var detach = buffer.AsSpan(0, read).IndexOf((byte)0x1d);
                await WriteAsync(buffer.AsMemory(0, detach < 0 ? read : detach), token).ConfigureAwait(false);
                if (detach >= 0) return;
            }
        }

        return await AttachStreamsAsync(stream, display, error, TypeAsync, attachment,
            terminal is not null && LocalUnixTerminal.IsTerminal(1)).ConfigureAwait(false);
    }

    internal static async Task<int> AttachStreamsAsync(Stream stream, Stream display, TextWriter error,
        Func<CancellationToken, Task> readKeys, LocalAttachment? attachment = null, bool saveModes = false)
    {
        // Busy workers close immediately. Wait for a repaint before consuming any input.
        var first = new byte[4096];
        var length = await stream.ReadAsync(first).ConfigureAwait(false);
        if (length == 0)
        {
            await error.WriteLineAsync("worker is busy or unavailable").ConfigureAwait(false);
            return 1;
        }
        // Save once per TTY attachment. Repaints only set absolute keyboard flags.
        if (saveModes)
            await display.WriteAsync("\x1b[?1;7;25;1000;1002;1003;1004;1005;1006;1015;2004s\x1b[>0u"u8.ToArray()).ConfigureAwait(false);
        try
        {
            using var client = attachment ?? new LocalAttachment();
            await display.WriteAsync(client.Display(first.AsSpan(0, length))).ConfigureAwait(false);
            using var stop = new CancellationTokenSource();
            async Task ShowAsync()
            {
                while (await stream.ReadAsync(first, stop.Token).ConfigureAwait(false) is var count and > 0)
                    await display.WriteAsync(client.Display(first.AsSpan(0, count)), stop.Token).ConfigureAwait(false);
            }

            var shown = ShowAsync();
            var typed = readKeys(stop.Token);
            var finished = await Task.WhenAny(shown, typed).ConfigureAwait(false);
            await stop.CancelAsync().ConfigureAwait(false);
            try { await Task.WhenAll(shown, typed).ConfigureAwait(false); }
            catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
            if (finished == shown)
                await error.WriteLineAsync("worker disconnected (program ended or viewer fell behind)").ConfigureAwait(false);
            return 0;
        }
        finally
        {
            if (saveModes)
            {
                const string reset = "\x1b[0m\x1b[?1049l\x1b[?25h\x1b[?1l\x1b[?7h\x1b[?1000l\x1b[?1002l\x1b[?1003l"
                    + "\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[>4;0m\x1b[<u"
                    + "\x1b[?1;7;25;1000;1002;1003;1004;1005;1006;1015;2004r";
                await display.WriteAsync(Encoding.ASCII.GetBytes(reset)).ConfigureAwait(false);
            }
        }
    }
}
