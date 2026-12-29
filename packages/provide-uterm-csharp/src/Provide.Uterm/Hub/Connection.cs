//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Hub;

/// <summary>Browser admission refusal with its WebSocket close code.</summary>
public sealed class BrowserRegistrationException : Exception
{
    public BrowserRegistrationException(int closeCode, string reason) : base(reason) => CloseCode = closeCode;

    public int CloseCode { get; }
}

/// <summary>Worker/browser registration and REST rate-limit facade.</summary>
public sealed partial class ConnectionManager
{
    private enum BrowserSendOutcome
    {
        Sent,
        PeerFailed,
        CallerCancelled,
    }

    private sealed record BrowserCleanupResult(
        long? OwnershipVersion,
        OwnershipPublicationToken? Publication = null);

    private readonly TermHub _hub;
    private Action<string>? _markWorkerOffline;

    internal Func<string, Task>? AfterReplacementPauseFenceWait { get; set; }

    internal ConnectionManager(TermHub hub) => _hub = hub;

    internal void ConfigureWorkerOfflineMarker(Action<string> marker) =>
        _markWorkerOffline = marker;

    public bool AllowRestAcquireFor(string clientId) => _hub.Limiter.AllowRestAcquire(clientId);

    public bool AllowRestSendFor(string clientId) => _hub.Limiter.AllowRestSend(clientId);

    public bool RegisterWorker(string workerId, IWorkerWs ws) =>
        RegisterWorkerAsync(workerId, ws).GetAwaiter().GetResult();

    private static long _arrivals;

    /// <summary>
    /// The next number in the order in which the connections of workers arrive. A route
    /// takes one before it answers the upgrade, for the answer may take longer than the
    /// worker waits: it comes back, and its older connection is registered after the newer.
    /// </summary>
    internal static long NextArrival() => Interlocked.Increment(ref _arrivals);

    /// <summary>
    /// Make <paramref name="ws"/> the worker of a session, in place of any other. False if
    /// there are too many workers. A lease lives on until it ends, whoever comes and goes: a
    /// worker that connects meanwhile is told to pause before anything else reaches it.
    /// </summary>
    /// <param name="workerId">The session.</param>
    /// <param name="ws">The connection.</param>
    /// <param name="ct">Ends the wait for what another one still does.</param>
    /// <param name="arrival">What <see cref="NextArrival"/> gave the connection; without one it arrives now.</param>
    /// <exception cref="WorkerReplacedException">One that arrived later stands, and is not to be displaced.</exception>
    public async Task<bool> RegisterWorkerAsync(
        string workerId,
        IWorkerWs ws,
        CancellationToken ct = default,
        long? arrival = null)
    {
        var arrived = arrival ?? NextArrival();
        var reservation = "worker-replacement-" + Guid.NewGuid().ToString("N");
        TaskCompletionSource? completion = null;
        PendingLifecycleTransition? lifecycleTransition = null;
        IWorkerWs? predecessor = null;
        HijackLease? pausedFor = null;
        var isLeased = false;
        OwnershipPublicationToken? ownershipPublication = null;
        var replacementReady = false;
        try
        {
            while (true)
            {
                Task? pendingCompletion = null;
                var waitedForPause = false;
                lock (_hub.SharedLock)
                {
                    if (_hub.Registry.Count >= _hub.MaxWorkers && !_hub.Registry.Contains(workerId))
                    {
                        return false;
                    }

                    var st = _hub.State.GetOrCreate(workerId);
                    // This registration's own transition is never terminal while it
                    // waits: it is preserveOnWorkerClear (a worker clear re-activates
                    // rather than clears it) and only this method completes it.
                    if (ReferenceEquals(st.WorkerWs, ws)) return true;
                    if (st.WorkerWs is not null && arrived < st.WorkerArrival) throw new WorkerReplacedException();
                    if (st.DisconnectResumeCompletion is { IsCompleted: false } lifecycleCompletion
                        && (completion is null
                            || !ReferenceEquals(lifecycleCompletion, completion.Task)))
                    {
                        lifecycleTransition ??= LifecycleTransitionCoordinator.EnqueueSuccessor(
                            st, reservation, preserveOnWorkerClear: true);
                        completion ??= lifecycleTransition.Completion;
                        pendingCompletion = lifecycleTransition.Activated.Task;
                    }
                    else if (st.PendingPauseCompletion is { Task.IsCompleted: false } pauseCompletion)
                    {
                        if (completion is null)
                        {
                            lifecycleTransition = LifecycleTransitionCoordinator.ReserveActive(
                                st, reservation, preserveOnWorkerClear: true);
                            completion = lifecycleTransition.Completion;
                            RestorePendingPauseReservation(st);
                        }
                        pendingCompletion = pauseCompletion.Task;
                        waitedForPause = true;
                    }
                    else if (st.InputSendPending is not null)
                    {
                        if (completion is null)
                        {
                            lifecycleTransition = LifecycleTransitionCoordinator.ReserveActive(
                                st, reservation, preserveOnWorkerClear: true);
                            completion = lifecycleTransition.Completion;
                        }
                        pendingCompletion = Task.WhenAny(
                            st.InputSendPending.Completion.Task,
                            lifecycleTransition!.Completion.Task);
                    }
                    else
                    {
                        var lease = st.Lease();
                        _ = lease.Expire(_hub.Clock.Monotonic());
                        isLeased = lease.IsActive(_hub.Clock.Monotonic());
                        predecessor = st.WorkerWs;
                        if (predecessor is not null && completion is null)
                        {
                            lifecycleTransition = LifecycleTransitionCoordinator.ReserveActive(
                                st, reservation, preserveOnWorkerClear: true);
                            completion = lifecycleTransition.Completion;
                        }

                        if (!isLeased || ws.IsTunnel || pausedFor is not null)
                        {
                            var wasLeased = !st.Lease().IsIdle;
                            st.ApplyLease(isLeased ? lease : new HijackLease());
                            if (!isLeased && predecessor is not null)
                            {
                                st.PendingDashboardBrowser = null;
                                st.PendingDashboardOwnershipVersion = null;
                                st.PendingPauseReservation = null;
                                st.PendingPauseObligation = null;
                                st.HijackOwnershipVersion++;
                                if (wasLeased)
                                {
                                    ownershipPublication = OwnershipPublicationToken.Released(
                                        workerId, st.HijackOwnershipVersion);
                                }
                            }

                            if (st.IsTunnelWorker || ws.IsTunnel) st.LastSnapshot = null;
                            st.WorkerWs = ws;
                            ScreenForOne.ForgetWhoWaits(st); // It is asked for a screen for everybody.
                            st.WorkerArrival = arrived;
                            st.LastActivityAt = _hub.Clock.Monotonic();
                            break;
                        }

                        pausedFor = lease;
                    }
                }

                if (pendingCompletion is null)
                {
                    // Before it stands, so that nothing else reaches it first. Not under the
                    // lock, for it may take a while: what changed meanwhile is looked at again.
                    // Until then the transition keeps everybody waiting who types or lets go.
                    await TellAsync(ws, PauseFrame(pausedFor!), ct).ConfigureAwait(false);
                    ct.ThrowIfCancellationRequested();
                    continue;
                }

                await pendingCompletion.WaitAsync(ct).ConfigureAwait(false);
                if (waitedForPause
                    && AfterReplacementPauseFenceWait is { } afterPauseWait)
                {
                    await afterPauseWait(workerId).ConfigureAwait(false);
                }
            }
            replacementReady = true;
        }
        finally
        {
            if (!replacementReady && completion is not null)
            {
                CompleteWorkerReplacementReservation(workerId, reservation, completion);
            }
        }

        if (pausedFor is not null && !isLeased)
        {
            // The lease ran out while it was told of it, and nobody else has it go on.
            await TellAsync(ws, HijackLeaseManager.ResumeFrame("lease-expired", _hub.Clock.Wall()), CancellationToken.None)
                .ConfigureAwait(false);
        }

        if (predecessor is null)
        {
            if (completion is not null)
            {
                CompleteWorkerReplacementReservation(workerId, reservation, completion);
            }
            return true;
        }
        try
        {
            if (ownershipPublication is not null)
            {
                await PublishOwnershipLostAsync(ownershipPublication).ConfigureAwait(false);
            }
            predecessor.Replaced();
        }
        finally
        {
            lock (_hub.SharedLock)
            {
                var st = _hub.Registry.Get(workerId);
                var transition = st is null || completion is null
                    ? null
                    : FindLifecycleTransition(st, reservation, completion);
                if (st is not null && transition is not null)
                {
                    LifecycleTransitionCoordinator.Complete(st, transition);
                }
            }
            completion?.TrySetResult();
        }
        return true;
    }

    /// <summary>Tells a worker that has just connected of the lease that lives.</summary>
    private Dictionary<string, object?> PauseFrame(HijackLease lease)
    {
        if (lease.IsRestActive(_hub.Clock.Monotonic()))
        {
            return HijackLeaseManager.PauseFrame(lease.Session!.Owner, lease.Session.HijackId, _hub.Clock.Wall());
        }

        return new()
        {
            ["type"] = "control",
            ["action"] = "pause",
            ["owner"] = "dashboard",
            ["lease_s"] = 0,
            ["ts"] = _hub.Clock.Wall(),
        };
    }

    /// <summary>Send a worker that has just connected a control frame. One that is gone already ends soon.</summary>
    private async Task TellAsync(IWorkerWs worker, Dictionary<string, object?> frame, CancellationToken ct)
    {
        using var bounded = CancellationTokenSource.CreateLinkedTokenSource(ct);
        bounded.CancelAfter(_hub.BrowserSendTimeout);
        try
        {
            await worker.SendTextAsync(ControlChannelCodec.EncodeControlFrame(frame), bounded.Token)
                .WaitAsync(_hub.BrowserSendTimeout, ct).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            _hub.Log("debug", $"worker_not_told action={frame["action"]} error={error.GetType().Name}");
        }
    }

    private void CompleteWorkerReplacementReservation(
        string workerId,
        string reservation,
        TaskCompletionSource completion)
    {
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            var transition = st is null
                ? null
                : FindLifecycleTransition(st, reservation, completion);
            if (st is not null && transition is not null)
            {
                LifecycleTransitionCoordinator.Complete(st, transition);
                RestorePendingPauseReservation(st);
            }
        }
        completion.TrySetResult();
    }

    private static void RestorePendingPauseReservation(WorkerTermState st)
    {
        if (st.PendingPauseCompletion is { Task.IsCompleted: false }
            && st.PendingPauseReservation is not null)
        {
            st.HijackPending = st.PendingPauseReservation;
        }
    }

    private static PendingLifecycleTransition? FindLifecycleTransition(
        WorkerTermState st,
        string reservation,
        TaskCompletionSource completion)
    {
        if (st.ActiveLifecycleTransition is { } active
            && active.Reservation == reservation
            && ReferenceEquals(active.Completion, completion))
        {
            return active;
        }
        return st.LifecycleTransitionQueue.FirstOrDefault(candidate =>
            candidate.Reservation == reservation
            && ReferenceEquals(candidate.Completion, completion));
    }

    private async Task PublishOwnershipLostAsync(OwnershipPublicationToken publication)
    {
        try
        {
            _hub.State.NotifyHijackChanged(publication);
        }
        catch
        {
            // Publication failures must not strand the replacement transition fence.
        }

        // Cannot throw: per-browser send failures are absorbed (and pruned)
        // inside, and CancellationToken.None leaves nothing to cancel.
        await BroadcastHijackStateAsync(
            publication.WorkerId, CancellationToken.None).ConfigureAwait(false);
    }

    public bool IsActiveWorker(string workerId, IWorkerWs ws)
    {
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            return st is not null && ReferenceEquals(st.WorkerWs, ws);
        }
    }

    /// <summary>
    /// Apply a <c>worker_hello</c>: record the announced input mode and the
    /// negotiated protocol version. Port of
    /// <c>ConnectionManager.set_worker_hello</c>.
    /// </summary>
    /// <remarks>
    /// A hello may raise the mode and may never lower a decided one. Two
    /// reasons to refuse and both are needed: a lease is actually held, or
    /// somebody decided the mode through an authenticated route. The second is
    /// the window a lease-only check leaves open — an operator sets
    /// <c>hijack</c> and then acquires, and a hello landing between those steps
    /// reverts the mode, so the acquire is refused for being in open mode and
    /// the operator's only clue is a failure that looks like their own mistake.
    ///
    /// Keyed on whether the hello would actually lower the mode rather than on
    /// its value, so a hello agreeing with a decided <c>open</c> is not a
    /// downgrade. And the decision flag is what makes the rule expressible:
    /// <c>InputMode</c> defaults to <c>hijack</c>, so refusing every lowering
    /// would refuse every worker that legitimately announces <c>open</c>.
    /// </remarks>
    /// <returns>
    /// <c>true</c> when the mode was applied, <c>false</c> for an unknown
    /// worker or a hello that would lower a decided mode.
    /// </returns>
    public bool SetWorkerHello(string workerId, string mode, int? protocolVersion = null) =>
        SetWorkerHelloCore(workerId, null, mode, protocolVersion).Applied;

    public bool SetWorkerHello(
        string workerId,
        IWorkerWs worker,
        string mode,
        int? protocolVersion = null) =>
        SetWorkerHelloCore(workerId, worker, mode, protocolVersion).Applied;

    internal (bool Current, bool Applied) SetWorkerHelloFrame(
        string workerId,
        IWorkerWs worker,
        string mode,
        int? protocolVersion = null) =>
        SetWorkerHelloCore(workerId, worker, mode, protocolVersion);

    private (bool Current, bool Applied) SetWorkerHelloCore(
        string workerId,
        IWorkerWs? expectedWorker,
        string mode,
        int? protocolVersion)
    {
        bool blocked;
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            if (st is null
                || expectedWorker is not null && !ReferenceEquals(st.WorkerWs, expectedWorker))
            {
                return (false, false);
            }

            var wouldLower = mode == InputModes.Open && st.InputMode == InputModes.Hijack;
            blocked = wouldLower && (st.InputModeSetByOperator || _hub.State.IsHijacked(st));
            if (!blocked)
            {
                // Raising the mode over an operator's decision retires it: the mode is the
                // worker's now, which may take it back. Agreeing leaves the decision standing.
                if (mode != st.InputMode) st.InputModeSetByOperator = false;
                st.InputMode = mode;
                if (protocolVersion is not null)
                {
                    st.ProtocolVersion = protocolVersion;
                }
            }
        }

        if (blocked)
        {
            // Named, because a counter cannot be. The server also increments
            // `worker_hello_mode_blocked_total`, which says refusals are
            // happening; this says which worker is causing them, which is what
            // somebody looking at a session stuck in hijack has to know. Same
            // place and same text as the reference
            // (bridge/hub/connection.py:set_worker_hello).
            //
            // Outside the lock: the sink is host code and must not run with the
            // hub's lock held. The decision is captured inside it instead.
            _hub.Log(
                "warning",
                $"worker_hello_mode_blocked worker_id={workerId} — a hello may not lower a decided mode to open");
            // Counted here rather than only at the WebSocket route, because the
            // refusal is this method's decision. Counting it upstream left any
            // other caller of this method logged but uncounted, so the two
            // signals disagreed about how often it happens.
            _hub.Metric("worker_hello_mode_blocked_total", 1);
            return (true, false);
        }

        return (true, true);
    }

    /// <summary>
    /// Linearize acceptance of a decoded worker frame against worker replacement.
    /// A caller may fan out the frame only when this returns <c>true</c>.
    /// </summary>
    public bool TryAcceptWorkerFrame(string workerId, IWorkerWs worker)
    {
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            return st is not null && ReferenceEquals(st.WorkerWs, worker);
        }
    }

    /// <summary>
    /// Keep a worker's screen as the current one and record it as an event. Returns the
    /// frame to broadcast, with its <c>event_seq</c>; null when the worker was replaced.
    /// </summary>
    public Dictionary<string, object?>? CommitSnapshot(
        string workerId,
        IWorkerWs worker,
        Dictionary<string, object?> snapshot) => _hub.Router.CommitSnapshot(workerId, worker, snapshot);

    /// <summary>
    /// Append an event of the worker that stands here, false if another one does. Output keeps
    /// the session from being idle; that a worker says how it is does not.
    /// </summary>
    public bool TryAppendWorkerEvent(
        string workerId,
        IWorkerWs worker,
        string eventType,
        Dictionary<string, object?> data,
        bool isActivity = true,
        bool shareScreen = false)
    {
        var prepared = _hub.Router.Prepare(eventType, data);
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            if (st is null || !ReferenceEquals(st.WorkerWs, worker)) return false;
            _hub.Router.Append(workerId, prepared);
            // A terminal tunnel answers no snapshot requests. Keep a bounded screen
            // for late joiners without adding a second event to history.
            if (shareScreen && st.IsTunnelWorker && eventType == "term" && data.GetValueOrDefault("data") is string output)
            {
                var before = st.LastSnapshot?.GetValueOrDefault("screen") as string;
                st.LastSnapshot = new()
                {
                    ["type"] = "snapshot", ["screen"] = CodePoints.Last(before + output, 32768), ["ts"] = _hub.Clock.Wall(),
                };
            }

            if (isActivity) st.LastActivityAt = _hub.Clock.Monotonic();
            return true;
        }
    }

    public (bool ShouldBroadcast, bool WasHijacked) DeregisterWorker(string workerId, IWorkerWs ws)
    {
        lock (_hub.SharedLock)
        {
            return DeregisterWorkerLocked(
                workerId, ws, markOffline: false, out _);
        }
    }

    /// <summary>
    /// Reconcile one captured worker transport exactly once. The worker identity
    /// check gates the registry update, lifecycle release, and publications, so
    /// a later receive-loop finalizer cannot tear down a replacement.
    /// </summary>
    public async Task<(bool Reconciled, bool WasHijacked)> ReconcileWorkerDisconnectAsync(
        string workerId,
        IWorkerWs ws)
    {
        (bool Reconciled, bool WasHijacked) result;
        OwnershipPublicationToken? ownershipPublication;
        lock (_hub.SharedLock)
        {
            result = DeregisterWorkerLocked(
                workerId, ws, markOffline: true, out ownershipPublication);
        }
        if (!result.Reconciled) return result;

        // Neither broadcast below can throw: per-browser send failures are
        // absorbed (and pruned) inside, and CancellationToken.None leaves
        // nothing to cancel, so teardown publication cannot strand successors.
        // A tunnel's lease ends before the tunnel does, a worker's after it.
        if (ws.IsTunnel) await TellLeaseEndedAsync().ConfigureAwait(false);
        await BroadcastToBrowsersAsync(
            workerId,
            new Dictionary<string, object?>
            {
                ["type"] = "worker_disconnected",
                ["worker_id"] = workerId,
                ["ts"] = _hub.Clock.Wall(),
            },
            CancellationToken.None).ConfigureAwait(false);
        if (!ws.IsTunnel) await TellLeaseEndedAsync().ConfigureAwait(false);
        return result;

        async Task TellLeaseEndedAsync()
        {
            if (ownershipPublication is null) return;
            try
            {
                _hub.State.NotifyHijackChanged(ownershipPublication);
            }
            catch
            {
                // Host callbacks cannot make authoritative teardown fail.
            }

            await BroadcastHijackStateAsync(workerId, CancellationToken.None).ConfigureAwait(false);
        }
    }

    private (bool Reconciled, bool WasHijacked) DeregisterWorkerLocked(
        string workerId,
        IWorkerWs ws,
        bool markOffline,
        out OwnershipPublicationToken? ownershipPublication)
    {
        var st = _hub.Registry.Get(workerId);
        if (st is null || !ReferenceEquals(st.WorkerWs, ws))
        {
            ownershipPublication = null;
            return (false, false);
        }

        var wasHijacked = st.HijackSession is not null || st.HijackOwner is not null;
        if (st.IsTunnelWorker) st.LastSnapshot = null;
        st.WorkerWs = null;
        ScreenForOne.ForgetWhoWaits(st);
        st.HijackSession = null;
        st.HijackOwner = null;
        st.HijackOwnerExpiresAt = null;
        st.PendingDashboardBrowser = null;
        st.PendingDashboardOwnershipVersion = null;
        st.PendingPauseReservation = null;
        st.PendingPauseObligation = null;
        var pendingPauseCompletion = st.PendingPauseCompletion;
        st.PendingPauseCompletion = null;
        if (wasHijacked)
        {
            st.HijackOwnershipVersion++;
            ownershipPublication = OwnershipPublicationToken.Released(
                workerId, st.HijackOwnershipVersion);
        }
        else
        {
            ownershipPublication = null;
        }
        if (markOffline)
        {
            try
            {
                _markWorkerOffline?.Invoke(workerId);
            }
            catch
            {
                // Host registry failures cannot strand lifecycle successors.
            }
        }
        // Mark the captured worker offline before activating a queued
        // replacement. Its route's subsequent online mark therefore wins.
        LifecycleTransitionCoordinator.Clear(st);
        pendingPauseCompletion?.TrySetResult();
        EndStreams(workerId);
        return (true, wasHijacked);
    }

    /// <summary>Tell whoever follows the events of a worker that it has gone.</summary>
    private void EndStreams(string workerId)
    {
        _hub.EventBus.CloseWorker(workerId);
        _hub.OperationBus.CloseWorker(workerId);
    }

    public bool DisconnectWorker(string workerId)
    {
        lock (_hub.SharedLock)
        {
            var st = _hub.Registry.Get(workerId);
            if (st?.WorkerWs is null) return false;
            if (st.IsTunnelWorker) st.LastSnapshot = null;
            st.WorkerWs = null;
            ScreenForOne.ForgetWhoWaits(st);
            EndStreams(workerId);
            return true;
        }
    }
}

/// <summary>A newer connection of the worker stands.</summary>
public sealed class WorkerReplacedException() : Exception("a newer connection of the worker stands");
