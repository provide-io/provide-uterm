//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Vnc;

/// <summary>
/// Pure stream dual-pump for human VNC relay (Go <c>ServeHumanRelay</c> semantics
/// without gRPC/WebSocket). Client→server is RFB-filtered; server→client is raw copy.
/// </summary>
public static class HumanRelay
{
    private const int PictureBufferSize = 81_920;

    /// <summary>Server→client raw byte copy (video/framebuffer path).</summary>
    /// <param name="clientDst">Who looks at the picture.</param>
    /// <param name="serverSrc">Where it comes from.</param>
    /// <param name="cancellationToken">Ends it at once.</param>
    /// <param name="clientGone">Ends the wait for more of the picture; what has come is still sent.</param>
    public static async Task PumpServerToClientAsync(
        Stream clientDst,
        Stream serverSrc,
        CancellationToken cancellationToken = default,
        CancellationToken clientGone = default)
    {
        using var either = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, clientGone);
        var buffer = new byte[PictureBufferSize];
        int count;
        while ((count = await serverSrc.ReadAsync(buffer, either.Token).ConfigureAwait(false)) > 0)
        {
            await clientDst.WriteAsync(buffer.AsMemory(0, count), cancellationToken).ConfigureAwait(false);
        }
    }

    private static readonly AsyncLocal<TimeSpan?> DrainTimeoutOverride = new();

    /// <summary>
    /// How long the second pump gets to finish on its own after the first ends.
    /// A test seam (internal) so the cancel-the-straggler arm runs without a
    /// two-second wait; production keeps the two seconds. The override is
    /// async-local, so a test that sets it changes only relays started from its
    /// own flow and never the relays of tests running in parallel with it.
    /// </summary>
    internal static TimeSpan DrainTimeout
    {
        get => DrainTimeoutOverride.Value ?? TimeSpan.FromSeconds(2);
        set => DrainTimeoutOverride.Value = value;
    }

    /// <summary>
    /// Concurrent dual pump until either direction ends or faults; cancels the peer.
    /// Filter errors (e.g. bad security type) are rethrown.
    /// </summary>
    public static async Task RelayAsync(
        Stream clientSrc,
        Stream serverDst,
        Stream serverSrc,
        Stream clientDst,
        RfbInputFilter.CanInject? canInject,
        string sessionId,
        string leaseId,
        string principalId,
        string principalRole,
        CancellationToken cancellationToken = default,
        Func<Task>? onFirstCompletion = null,
        CancellationToken ended = default)
    {
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = linked.Token;

        using var clientGone = new CancellationTokenSource();

        bool MayInject() => canInject is not null && canInject(sessionId, leaseId, principalId, principalRole);
        var held = new HeldDown(serverDst);

        var clientPump = Task.Run(
            async () =>
            {
                using var ended = new CancellationTokenSource();
                var lease = held.LetGoWithTheLeaseAsync(MayInject, ended.Token);
                try
                {
                    await RfbInputFilter.FilterClientInputAsync(serverDst, clientSrc, MayInject, held, token).ConfigureAwait(false);
                }
                catch (OperationCanceledException) when (token.IsCancellationRequested)
                {
                    // peer finished first
                }
                catch (EndOfStreamException)
                {
                    // clean client EOF mid-message treated as end-of-relay
                }
                finally
                {
                    await ended.CancelAsync().ConfigureAwait(false);
                    await lease.ConfigureAwait(false);
                    held.LetGo(); // nothing of the client comes any more
                }
            },
            CancellationToken.None);

        var serverPump = Task.Run(
            async () =>
            {
                try
                {
                    await PumpServerToClientAsync(clientDst, serverSrc, token, clientGone.Token).ConfigureAwait(false);
                }
                catch (OperationCanceledException) when (token.IsCancellationRequested || clientGone.IsCancellationRequested)
                {
                    // peer finished first
                }
                catch (IOException)
                {
                    // upstream closed
                }
            },
            CancellationToken.None);

        // Wait for first completion, or the order to end, then drain the rest (bounded).
        var order = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var ordered = ended.Register(() => order.TrySetResult()).ConfigureAwait(false);
        var first = await Task.WhenAny(clientPump, serverPump, order.Task).ConfigureAwait(false);

        // Tell the peer the relay is over BEFORE anything is cancelled. The pump
        // that is still running is parked on a read, and for the client side that
        // read is a WebSocket receive: cancelling its token aborts the socket, which
        // resets the connection, denies the peer its close handshake and discards
        // whatever the transport had not flushed. Announcing the close instead lets
        // that read finish on its own with a close frame.
        if (onFirstCompletion is not null)
        {
            try
            {
                await onFirstCompletion().ConfigureAwait(false);
            }
            catch (Exception)
            {
                // best-effort: the peer may already be gone
            }
        }

        // A console whose picture stands still sends nothing, for as long as it likes.
        if (!ReferenceEquals(first, serverPump)) await clientGone.CancelAsync().ConfigureAwait(false);

        var drain = Task.WhenAll(clientPump, serverPump);
        var finished = await Task.WhenAny(drain, Task.Delay(DrainTimeout, CancellationToken.None))
            .ConfigureAwait(false);
        if (!ReferenceEquals(finished, drain))
        {
            // The peer never answered the close. Cancelling is the only way out now,
            // and an abort here costs nothing that was still deliverable.
            linked.Cancel();
        }

        if (ReferenceEquals(finished, drain))
        {
            // Observe exceptions from both; prefer client-pump filter errors.
            if (clientPump.IsFaulted)
            {
                clientPump.GetAwaiter().GetResult();
            }

            if (serverPump.IsFaulted)
            {
                serverPump.GetAwaiter().GetResult();
            }
        }
        else if (first.IsFaulted)
        {
            first.GetAwaiter().GetResult();
        }
    }
}
