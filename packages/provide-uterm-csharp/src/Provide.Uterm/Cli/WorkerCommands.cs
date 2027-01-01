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

    internal static readonly Command Worker = new(
        "worker", "run a persistent terminal worker", "Run a program on a persistent terminal with optional hub access.",
        [
            new("--id", "worker identifier", "NAME", IsRequired: true),
            SocketPath,
            new("--server", "hub URL", "URL"),
            new("--token-file", "worker bearer token file", "FILE"),
            new("CMD", "command and arguments", Kind: ArgumentKind.Rest, IsRequired: true),
        ], RunAsync);

    internal static readonly Command Attach = new(
        "attach", "attach to a local terminal worker", "Attach directly to a worker. Press Ctrl+] to detach.",
        [SocketPath], AttachAsync);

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
        var worker = new PersistentWorker(given.Needed("--id"), given.Needed("--socket"), given.Rest, given.Text("--server"),
            given.Text("--token-file") is { } file ? ReadToken(file) : null);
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
        using var stream = await PersistentWorker.AttachAsync(given.Needed("--socket")).ConfigureAwait(false);
        using var terminal = LocalUnixTerminal.IsTerminal(0) ? new LocalUnixTerminal() : null;
        terminal?.Start();
        var keyboard = terminal is null ? Console.OpenStandardInput() : null;
        var display = Console.OpenStandardOutput();

        async Task TypeAsync(CancellationToken token)
        {
            var buffer = new byte[4096];
            while (true)
            {
                var read = terminal is null
                    ? await keyboard!.ReadAsync(buffer, token).AsTask().WaitAsync(token).ConfigureAwait(false)
                    : await terminal.ReadAsync(buffer, token).ConfigureAwait(false);
                if (read == 0) return;
                var detach = buffer.AsSpan(0, read).IndexOf((byte)0x1d);
                await stream.WriteAsync(buffer.AsMemory(0, detach < 0 ? read : detach), token).ConfigureAwait(false);
                if (detach >= 0) return;
            }
        }

        return await AttachStreamsAsync(stream, display, error, TypeAsync).ConfigureAwait(false);
    }

    internal static async Task<int> AttachStreamsAsync(Stream stream, Stream display, TextWriter error,
        Func<CancellationToken, Task> readKeys)
    {
        // Busy workers close immediately. Wait for a repaint before consuming any input.
        var first = new byte[4096];
        var length = await stream.ReadAsync(first).ConfigureAwait(false);
        if (length == 0)
        {
            await error.WriteLineAsync("worker is busy or unavailable").ConfigureAwait(false);
            return 1;
        }
        await display.WriteAsync(first.AsMemory(0, length)).ConfigureAwait(false);
        using var stop = new CancellationTokenSource();
        var shown = stream.CopyToAsync(display, 4096, stop.Token);
        var typed = readKeys(stop.Token);
        var finished = await Task.WhenAny(shown, typed).ConfigureAwait(false);
        await stop.CancelAsync().ConfigureAwait(false);
        try { await Task.WhenAll(shown, typed).ConfigureAwait(false); }
        catch (OperationCanceledException) when (stop.IsCancellationRequested) { }
        if (finished == shown)
            await error.WriteLineAsync("worker disconnected (program ended or viewer fell behind)").ConfigureAwait(false);
        return 0;
    }
}
