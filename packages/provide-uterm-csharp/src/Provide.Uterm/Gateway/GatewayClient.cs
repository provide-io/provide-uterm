//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.Sockets;
using System.Threading.Channels;

namespace Provide.Uterm.Gateway;

/// <summary>
/// A telnet client on the other end of <paramref name="local"/>, with the protocol taken out of
/// what it types. It outlives a connection to the server: what it typed while there was none is
/// for the next.
/// </summary>
internal sealed class GatewayClient(Stream local, bool isAsked) : IDisposable
{
    /// <summary>Pieces that wait for the server before the client has to.</summary>
    private const int MostPieces = 16;

    private static readonly TimeSpan ToAnswer = TimeSpan.FromSeconds(0.4);

    private readonly Channel<byte[]> _typed = Channel.CreateBounded<byte[]>(MostPieces);
    private readonly TaskCompletionSource _answered = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly SemaphoreSlim _turn = new(1, 1);
    private readonly CancellationTokenSource _stopping = new();

    internal IacNegotiator Negotiator { get; } = new();

    /// <summary>What it typed, one piece after another. It ends when the client has gone.</summary>
    internal ChannelReader<byte[]> Typed => _typed.Reader;

    /// <summary>Done when the client has gone, though it may have typed something before.</summary>
    internal Task Gone { get; private set; } = Task.CompletedTask;

    /// <summary>
    /// Start to read, and ask it first which terminal it has, if it is to be asked. It is not
    /// waited for long: one that does not answer is served all the same.
    /// </summary>
    internal async Task StartAsync(CancellationToken ct)
    {
        if (isAsked) await WriteAsync(IacNegotiator.Questions, ct).ConfigureAwait(false);
        Gone = ReadAsync(_stopping.Token);
        if (isAsked) await Task.WhenAny(_answered.Task, Gone, Task.Delay(ToAnswer, ct)).ConfigureAwait(false);
    }

    private async Task ReadAsync(CancellationToken ct)
    {
        var buffer = new byte[4096];
        try
        {
            while (await local.ReadAsync(buffer, ct).ConfigureAwait(false) is var count and > 0)
            {
                var typed = isAsked ? await AnswerAsync(buffer.AsMemory(0, count), ct).ConfigureAwait(false) : IacNegotiator.Strip(buffer.AsSpan(0, count));
                if (typed.Length > 0) await _typed.Writer.WriteAsync(typed, ct).ConfigureAwait(false);
            }
        }
        catch (Exception error) when (IsGone(error))
        {
            // As good as its last word.
        }
        finally
        {
            _typed.Writer.Complete();
        }
    }

    private async Task<byte[]> AnswerAsync(ReadOnlyMemory<byte> sent, CancellationToken ct)
    {
        var (reply, typed) = Negotiator.Feed(sent.Span);
        if (reply.Length > 0) await WriteAsync(reply, ct).ConfigureAwait(false);
        if (Negotiator.IsDone) _answered.TrySetResult();
        return typed;
    }

    /// <summary>Whether an error says that the other side is no longer there, or that we are leaving.</summary>
    internal static bool IsGone(Exception error) => error is IOException or SocketException or ObjectDisposedException or OperationCanceledException;

    internal async Task WriteAsync(byte[] data, CancellationToken ct)
    {
        await _turn.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            await local.WriteAsync(data, ct).ConfigureAwait(false);
            await local.FlushAsync(ct).ConfigureAwait(false);
        }
        finally
        {
            _turn.Release();
        }
    }

    public void Dispose() => _stopping.Cancel();
}
