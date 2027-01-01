//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Threading.Channels;
using Provide.Uterm.Platform;
using Provide.Uterm.Pty;

namespace Provide.Uterm.TunnelClient;

/// <summary>A terminal that <c>uterm share</c> shows to others.</summary>
internal interface ISharedTerminal : IAsyncDisposable
{
    /// <summary>What there is to see next; 0 when nothing more will come.</summary>
    Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct);

    /// <summary>What a viewer has typed.</summary>
    /// <exception cref="IOException">Nobody takes it any more, which is no end of what there is to see.</exception>
    Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken ct);

    /// <summary>Bring it to its end. What it still says can be read.</summary>
    void HangUp();
}

/// <summary>A program on a terminal of its own.</summary>
internal sealed class SpawnedTerminal : ISharedTerminal
{
    private const int Cols = 80;
    private const int Rows = 24;

    private readonly SafeUnixFdStream _program;

    private SpawnedTerminal(SafeUnixFdStream program) => _program = program;

    /// <summary>Start <paramref name="command"/>, or the user's shell if it is empty, with all of this process's environment.</summary>
    /// <exception cref="ProgramStartException">There is no such program, or it cannot be run.</exception>
    internal static SpawnedTerminal Start(IReadOnlyList<string> command, int cols = Cols, int rows = Rows,
        string? cwd = null, IReadOnlyDictionary<string, string>? overrides = null)
    {
        var environment = ChildEnvironment.ThisProcess();
        if (overrides is not null)
            foreach (var (key, value) in overrides) environment[key] = value;
        var name = command.Count > 0 ? command[0] : environment.GetValueOrDefault("SHELL") is { Length: > 0 } shell ? shell : "/bin/sh";
        return new(NativeUnixPty.Spawn(PathOf(name, environment.GetValueOrDefault("PATH", ""), cwd), [.. command.Skip(1)], cols, rows, environment, echo: true, cwd: cwd));
    }

    /// <summary>Where the program is that somebody has named. A name with a slash is a path already.</summary>
    internal static string PathOf(string name, string path, string? cwd = null)
    {
        if (name.Contains('/', StringComparison.Ordinal)) return name;
        return name.Length > 0 && path.Split(':').Select(directory => Path.Combine(Path.Combine(cwd ?? "", directory.Length > 0 ? directory : "."), name)).FirstOrDefault(IsProgram) is { } found
            ? found
            : throw new ProgramStartException(name, "No such file or directory");
    }

    private static bool IsProgram(string file) =>
        OsPlatform.HasUnixFileModes && File.Exists(file) && (File.GetUnixFileMode(file) & (UnixFileMode.UserExecute | UnixFileMode.GroupExecute | UnixFileMode.OtherExecute)) != 0;

    public Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct) => _program.ReadAsync(buffer, ct).AsTask();

    public Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken ct) => _program.WriteAsync(data, ct).AsTask();

    internal int? ExitCode => _program.ExitCode;

    public void HangUp() => _program.HangUp();

    internal void Resize(int cols, int rows) => _program.Resize(cols, rows);

    public ValueTask DisposeAsync() => new(_program.EndAsync());
}

/// <summary>
/// The terminal that this program was started in: others see what is typed here, and this
/// terminal shows what they type. Ctrl-C ends it.
/// </summary>
internal sealed class AttachedTerminal(ILocalTerminal terminal) : ISharedTerminal
{
    private const byte CtrlC = 3;

    private readonly CancellationTokenSource _ended = new();

    public async Task<int> ReadAsync(Memory<byte> buffer, CancellationToken ct)
    {
        if (_ended.IsCancellationRequested) return 0;
        using var either = CancellationTokenSource.CreateLinkedTokenSource(ct, _ended.Token);
        try
        {
            var typed = await terminal.ReadAsync(buffer, either.Token).ConfigureAwait(false);
            if (buffer.Span[..typed].IndexOf(CtrlC) is var at and >= 0)
            {
                HangUp();
                return at;
            }

            return typed;
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        {
            return 0;
        }
    }

    public Task WriteAsync(ReadOnlyMemory<byte> data, CancellationToken ct) => Task.Run(() => terminal.Write(data.Span), ct);

    public void HangUp() => _ended.Cancel();

    public ValueTask DisposeAsync()
    {
        terminal.Dispose();
        return ValueTask.CompletedTask;
    }
}

/// <summary>Carries a terminal through a tunnel, both ways, until one of the two ends.</summary>
internal static class ShareBridge
{
    private const int Chunk = 4096;

    /// <summary>Messages with what was typed that wait for the terminal before the tunnel has to.</summary>
    private const int MostTyped = 1024;

    /// <summary>
    /// How long the last output has to be sent once sharing is stopped: the server may take
    /// nothing any more, and the program may not end.
    /// </summary>
    private static readonly TimeSpan LastOutput = TimeSpan.FromSeconds(1);

    private static readonly TimeSpan Look = TimeSpan.FromMilliseconds(50);

    /// <summary>
    /// Share <paramref name="terminal"/> until it ends, the tunnel does, or
    /// <paramref name="stopped"/> is done.
    /// </summary>
    /// <returns>Whether it was the tunnel.</returns>
    internal static async Task<bool> RunAsync(Client tunnel, ISharedTerminal terminal, Task stopped)
    {
        using var over = new CancellationTokenSource();
        var typed = Channel.CreateBounded<ReadOnlyMemory<byte>>(MostTyped);
        var showing = ShowAsync(tunnel, terminal, over.Token);
        var receiving = ReceiveAsync(tunnel, typed.Writer, over.Token);
        var typing = TypeAsync(terminal, typed.Reader, over.Token);
        var first = await Task.WhenAny(showing, receiving, stopped).ConfigureAwait(false);
        var isLost = first == receiving || (first == showing && await showing.ConfigureAwait(false));
        if (first == stopped)
        {
            terminal.HangUp();
            await Task.WhenAny(showing, Task.Delay(LastOutput, CancellationToken.None)).ConfigureAwait(false);
        }

        await over.CancelAsync().ConfigureAwait(false);
        await Task.WhenAll(showing, receiving, typing).ConfigureAwait(false);
        return isLost;
    }

    /// <summary>Send what there is to see, and that there is no more. True when the tunnel has ended first.</summary>
    private static async Task<bool> ShowAsync(Client tunnel, ISharedTerminal terminal, CancellationToken ct)
    {
        var buffer = new byte[Chunk];
        while (true)
        {
            int count;
            try
            {
                count = await terminal.ReadAsync(buffer, ct).ConfigureAwait(false);
            }
            catch (Exception error) when (error is IOException or OperationCanceledException)
            {
                count = 0;
            }

            try
            {
                await tunnel.SendFrameAsync(
                    TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, buffer.AsSpan(0, count), count > 0 ? TunnelProtocol.FlagData : TunnelProtocol.FlagEof), ct)
                    .ConfigureAwait(false);
            }
            catch (Exception error) when (Client.IsEnd(error))
            {
                return count > 0;
            }

            if (count == 0) return false;
        }
    }

    /// <summary>Take what viewers type, until the tunnel ends.</summary>
    private static async Task ReceiveAsync(Client tunnel, ChannelWriter<ReadOnlyMemory<byte>> typed, CancellationToken ct)
    {
        try
        {
            while (await tunnel.RecvMessageAsync(ct).ConfigureAwait(false) is { Length: > 0 } message)
            {
                // Every message is a frame: its header is not for the program, nor is another channel.
                if (message is not [TunnelProtocol.ChannelData, _, _, ..]) continue;
                // A program that takes nothing holds up the reading in the end, and then it takes a ping to see a lost tunnel.
                var input = message.AsMemory(2);
                while (!typed.TryWrite(input))
                {
                    if (!tunnel.Connected) return;
                    await Task.Delay(Look, ct).ConfigureAwait(false);
                }
            }
        }
        catch (Exception error) when (Client.IsEnd(error))
        {
            // Nobody types any more.
        }
        finally
        {
            typed.TryComplete();
        }
    }

    private static async Task TypeAsync(ISharedTerminal terminal, ChannelReader<ReadOnlyMemory<byte>> typed, CancellationToken ct)
    {
        try
        {
            await foreach (var data in typed.ReadAllAsync(ct).ConfigureAwait(false))
            {
                try
                {
                    await terminal.WriteAsync(data, ct).ConfigureAwait(false);
                }
                catch (IOException)
                {
                    // A program that has ended takes nothing more. What it said last may still be on
                    // its way out, and the reading of that says when it is over.
                }
            }
        }
        catch (OperationCanceledException)
        {
            // Over.
        }
    }
}
