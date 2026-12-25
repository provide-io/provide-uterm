//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Text;

namespace Provide.Uterm.Fanout;

public sealed record FanoutOutputEvent(string Type, string Text);

public interface IFanoutOutputSubscription : IAsyncDisposable
{
    ValueTask<FanoutOutputEvent?> ReadAsync(CancellationToken ct);

    /// <summary>Events already buffered and not yet handed back by <see cref="ReadAsync"/>.</summary>
    /// <remarks>
    /// Required rather than defaulted to zero: it is the only signal that
    /// separates a member still talking from one that finished, and a
    /// subscription allowed to stay silent about it would have every truncated
    /// response reported as complete. Every bus this models has it -- a channel
    /// reader's Count here, a queue length in Go, qsize in Python.
    /// </remarks>
    int Pending { get; }
}

internal sealed class EmptyFanoutOutputSubscription : IFanoutOutputSubscription
{
    internal static readonly EmptyFanoutOutputSubscription Instance = new();
    public ValueTask<FanoutOutputEvent?> ReadAsync(CancellationToken ct) => ValueTask.FromResult<FanoutOutputEvent?>(null);
    public int Pending => 0;
    public ValueTask DisposeAsync() => ValueTask.CompletedTask;
}

internal static class OutputCollector
{
    /// <summary>What is kept of a member's output, in bytes of UTF-8: the newest.</summary>
    internal const int MaxOutputBytes = 1024 * 1024;

    /// <summary>The end of a text, as many bytes of UTF-8 as may be and no part of a character.</summary>
    private static string Newest(string text)
    {
        // No char is more than three bytes, so most output need not be encoded to know.
        if (text.Length <= MaxOutputBytes / 3) return text;
        var bytes = Encoding.UTF8.GetBytes(text);
        if (bytes.Length <= MaxOutputBytes) return text;
        var from = bytes.Length - MaxOutputBytes;
        while ((bytes[from] & 0xC0) == 0x80) from++;
        return Encoding.UTF8.GetString(bytes, from, bytes.Length - from);
    }

    internal static async Task<(string Output, int ElapsedMs, bool DeadlineExceeded)> CollectAsync(
        IFanoutOutputSubscription subscription,
        int quiesceMs,
        int maxResponseMs,
        CancellationToken ct)
    {
        var clock = Stopwatch.StartNew();
        var term = new StringBuilder();
        var snapshot = "";
        quiesceMs = Math.Max(1, quiesceMs);
        maxResponseMs = Math.Max(1, maxResponseMs);

        while (clock.ElapsedMilliseconds < maxResponseMs)
        {
            var remaining = maxResponseMs - (int)clock.ElapsedMilliseconds;
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
            FanoutOutputEvent? item;
            try
            {
                // Start the read before arming the window, and arm it only if
                // the read did not already have output to hand back. A reader
                // checks its token before its buffer -- ChannelReader.ReadAsync
                // does exactly that -- so arming first means an expired window
                // can throw away output that was sitting there the whole time,
                // and the collector reports a silence that never happened.
                //
                // Output that is already available has not been quiet for any
                // length of time, so no deadline should be able to outrank it.
                // Only a read that must actually wait gets a window.
                var read = subscription.ReadAsync(timeout.Token);
                if (!read.IsCompleted) timeout.CancelAfter(Math.Min(quiesceMs, remaining));
                item = await read.ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested)
            {
                // Quiet, or the cap cut a quiesce window short. Which of the two it
                // was does not matter: what is still queued at exit tells whether
                // the member had finished.
                break;
            }

            if (item is null) break;
            if (string.Equals(item.Type, "term", StringComparison.Ordinal))
            {
                term.Append(item.Text);
                if (term.Length > 2 * MaxOutputBytes)
                {
                    var newest = Newest(term.ToString());
                    term.Clear().Append(newest);
                }
            }
            else if (string.Equals(item.Type, "snapshot", StringComparison.Ordinal))
            {
                snapshot = item.Text;
            }
        }

        // Truncated means we stopped with more still queued -- the member had
        // not finished talking. Deriving it from what is LEFT, rather than from
        // which exit fired, is what makes it reliable: the loop reaches its own
        // budget condition only if an event happens to land in the final
        // moments, so keying on that lost the truncation whenever the producer
        // stalled near the end.
        var deadlineExceeded = subscription.Pending > 0;

        return (Newest(term.Length > 0 ? term.ToString() : snapshot), (int)clock.ElapsedMilliseconds, deadlineExceeded);
    }
}
