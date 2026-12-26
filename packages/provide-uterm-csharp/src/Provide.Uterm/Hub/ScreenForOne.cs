//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Hub;

/// <summary>
/// The present screen of a session for one who has just come, and for nobody else. Port of
/// the reference's <c>hub/screen_for_one.py</c>.
///
/// <para>What the hub has stored is the last snapshot that the worker sent, and a worker that
/// sends its output only may not have sent one for hours. So the hub asks the worker itself,
/// for whoever joins and for whoever fell behind.</para>
///
/// <para>The answer goes to those who wait for one. Nobody else may notice, least of all the
/// holder of a hijack, who may be waiting for a certain screen: it is not stored, is no event
/// of the session, and is told by the id of its question. A worker that does not send the id
/// back is not refused: its answer is a snapshot like any other, for everybody.</para>
///
/// <para>Many who join at once lead to one question. The worker's answer comes after the join
/// in its stream, so it is new enough for whoever joined while the question was out.</para>
/// </summary>
internal sealed class ScreenForOne(TermHub hub, string timeout)
{
    /// <summary>What the id of such a question begins with.</summary>
    internal const string Prefix = "join:";

    /// <summary>After so many seconds a question counts as lost, and the next who joins asks again.</summary>
    internal const double LostAfterSeconds = 5;

    /// <summary>Whether a snapshot with this id answers a question that was asked for somebody.</summary>
    internal static bool IsForThoseWhoWait(object? reqId) => reqId is string id && id.StartsWith(Prefix, StringComparison.Ordinal);

    /// <summary>Have the worker's present screen shown to a browser of the session.</summary>
    internal async Task RequestAsync(string workerId, object browser, CancellationToken ct = default)
    {
        IWorkerWs worker;
        lock (hub.SharedLock)
        {
            // The agent of a tunnel has no answer to give.
            if (hub.Registry.Get(workerId) is not { WorkerWs: not null, IsTunnelWorker: false } st || !st.Browsers.ContainsKey(browser)) return;

            // Whoever left meanwhile is forgotten here, for a worker may never answer.
            st.AwaitingScreen.RemoveWhere(waiting => !st.Browsers.ContainsKey(waiting));
            st.AwaitingScreen.Add(browser);
            var now = hub.Clock.Monotonic();
            if (now - st.ScreenAskedAt < LostAfterSeconds) return;
            worker = st.WorkerWs;
            st.ScreenAskedAt = now;
            StopDeadline(st);
            if (timeout is "retry" or "warn")
            {
                st.ScreenDeadline = new CancellationTokenSource();
                st.ScreenTimeoutTask = OnTimeoutAsync(workerId, worker, st.ScreenDeadline.Token);
            }
        }

        await AskAsync(workerId, worker, ct).ConfigureAwait(false);
    }

    private Task AskAsync(string workerId, IWorkerWs worker, CancellationToken ct) =>
        hub.Conn.SendWorkerAsync(workerId, new Dictionary<string, object?>
        {
            ["type"] = "snapshot_req",
            ["req_id"] = Prefix + Guid.NewGuid(),
            ["ts"] = hub.Clock.Wall(),
        }, ct, worker);

    private async Task OnTimeoutAsync(string workerId, IWorkerWs worker, CancellationToken ct)
    {
        try
        {
            await hub.Clock.SleepAsync(LostAfterSeconds, ct).ConfigureAwait(false);
            HashSet<object> waiting;
            lock (hub.SharedLock)
            {
                if (ct.IsCancellationRequested || hub.Registry.Get(workerId) is not { } state ||
                    !ReferenceEquals(worker, state.WorkerWs) || state.AwaitingScreen.Count == 0) return;
                waiting = [.. state.AwaitingScreen];
                if (timeout == "retry") state.ScreenAskedAt = hub.Clock.Monotonic();
            }

            if (timeout == "retry") await AskAsync(workerId, worker, ct).ConfigureAwait(false);
            else await hub.Conn.BroadcastToBrowsersAsync(workerId, new()
            {
                ["type"] = "error", ["message"] = "The worker has not sent its current screen.",
            }, ct, only: waiting).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (ct.IsCancellationRequested) { }
    }

    internal static void StopDeadline(WorkerTermState st)
    {
        var deadline = st.ScreenDeadline;
        st.ScreenDeadline = null;
        deadline?.Cancel();
        deadline?.Dispose();
    }

    /// <summary>Show those who wait the screen that a worker answered with. False when that worker does not stand any more.</summary>
    internal async Task<bool> ShowAsync(string workerId, IWorkerWs worker, Dictionary<string, object?> screen, CancellationToken ct)
    {
        HashSet<object> waiting;
        lock (hub.SharedLock)
        {
            if (hub.Registry.Get(workerId) is not { } st || !ReferenceEquals(st.WorkerWs, worker)) return false;
            waiting = [.. st.AwaitingScreen];
            ForgetWhoWaits(st);
        }

        if (waiting.Count > 0) await hub.Conn.BroadcastToBrowsersAsync(workerId, screen, ct, only: waiting).ConfigureAwait(false);
        return true;
    }

    /// <summary>There is no question out any more. To be called with the lock held.</summary>
    internal static void ForgetWhoWaits(WorkerTermState st)
    {
        StopDeadline(st);
        st.AwaitingScreen.Clear();
        st.ScreenAskedAt = null;
    }
}
