//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

// What is open with a right, and ends with it. Port of server/withdrawal.py.
//
// A terminal, a console, an event stream, a request that waits, a lease and the agent of a
// tunnel were each let in once. Every one of them is a Visit, and Visits has it judged again
// when something about its session, its link or its key changes, when a sign-in runs out, and
// every RecheckSeconds for what changes elsewhere: in a policy engine, or by the clock.
// Whoever has less left than they were let in with is ended, and comes back with what they may.
//
// A judge that gets no answer has not heard a no. It is asked again after longer and longer
// pauses, and only when there was no answer at all for GiveUpAfterSeconds does what it should
// have judged end (Patience).

/// <summary>How a visit ends: the close of a socket, the last event of a stream, or the refusal of a request.</summary>
internal sealed record End(
    int Code, string Reason, string LastEvent = "", int Status = 403, string Detail = "insufficient privileges")
{
    /// <summary>
    /// The link that opened this is good no more. 4410 echoes HTTP 410 Gone: the grant existed,
    /// exists no longer, and nothing is gained by connecting again. The words are generic on
    /// purpose: whoever embeds this knows why and can say so.
    /// </summary>
    internal static readonly End Link = new(4410, "viewer access revoked", "viewer_access_revoked");

    /// <summary>The token that an agent runs its tunnel with is good no more.</summary>
    internal static readonly End Tunnel = new(Link.Code, "the token of this tunnel is no longer valid");

    /// <summary>They may do less than what this was opened for. 4403 echoes HTTP 403; to connect again gives them what is left.</summary>
    internal static readonly End Changed = new(4403, "your access to this session has changed", "access_changed");

    internal static readonly End Unanswered = Changed with { Reason = "your access to this session cannot be checked" };

    /// <summary>The sign-in has run out that this was opened with. 4401 echoes HTTP 401: come back, and sign in anew.</summary>
    internal static readonly End SignedOut =
        new(4401, "your sign-in has ended", "sign_in_ended", 401, "authentication required");

    /// <summary>What an event stream says before it stops.</summary>
    internal string EventLine => $"data: {JsonSerializer.Serialize(new { type = LastEvent, reason = Reason })}\n\n";
}

/// <summary>Whoever knows whether a visit may go on did not say.</summary>
internal sealed class NoAnswerException(string question) : Exception(question);

/// <summary>How long to go on without an answer.</summary>
internal sealed class Patience(IClock clock)
{
    internal const double GiveUpAfterSeconds = 300;
    private const double FirstRetrySeconds = 1;

    private double? _silentSince;
    private double _pause;

    /// <summary>There was one, and all is forgotten.</summary>
    internal void Answered() => _silentSince = null;

    /// <summary>How many seconds to wait before asking again, after no answer; null once it is enough.</summary>
    internal double? Pause()
    {
        var now = clock.Monotonic();
        if (_silentSince is null) (_silentSince, _pause) = (now, FirstRetrySeconds);
        var left = _silentSince.Value + GiveUpAfterSeconds - now;
        if (left <= 0) return null;
        var pause = Math.Min(_pause, left);
        _pause = Math.Min(_pause * 2, Visits.RecheckSeconds);
        return pause;
    }
}

/// <summary>What somebody comes through. A <see cref="Lease"/> is what drives a session by requests.</summary>
internal enum Door
{
    Terminal,
    Console,
    Reader,
    Lease,

    /// <summary>
    /// The door of the program that runs a tunnel. It has the tunnel's own token and no other
    /// right to it, whoever a proxy says that it is.
    /// </summary>
    Agent,
}

/// <summary>Who somebody is, and as what they were let in.</summary>
internal sealed record Grounds
{
    internal Principal? Principal { get; init; }

    /// <summary>The link they came with, as they sent it.</summary>
    internal string LinkToken { get; init; } = "";

    /// <summary>What a terminal was opened as; null until it is.</summary>
    internal string? Role { get; init; }

    /// <summary>Whether the terminal is of a worker that no session describes.</summary>
    internal bool Adhoc { get; init; }

    /// <summary>Whether they are there to watch only, and are not told of the people in the session; null if nobody asked.</summary>
    internal bool? OnlyWatches { get; init; }

    /// <summary>The token of a tunnel that its agent came with. Whoever came with the one for every worker has none.</summary>
    internal string? AgentToken { get; init; }

    internal string? HijackId { get; init; }
}

/// <summary>One thing that is open.</summary>
internal sealed class Visit(string sessionId, Door door)
{
    private readonly Lock _gate = new();
    private readonly TaskCompletionSource _ended = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly CancellationTokenSource _endedToken = new();
    private readonly CancellationTokenSource _over = new();
    private TaskCompletionSource _changed = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private End? _end;
    private volatile Grounds _grounds = new();

    internal string SessionId { get; } = sessionId;

    internal Door Door { get; } = door;

    internal Grounds Grounds
    {
        get => _grounds;
        set => _grounds = value;
    }

    /// <summary>How it was ended; null while it was not.</summary>
    internal End? End => Volatile.Read(ref _end);

    internal Task Ended => _ended.Task;

    /// <summary>Cancelled when it is ended.</summary>
    internal CancellationToken EndedToken => _endedToken.Token;

    /// <summary>Cancelled when the visit is over, however it ended.</summary>
    internal CancellationToken Over => _over.Token;

    /// <summary>Done once something has changed that it has not been judged by.</summary>
    internal Task Changed
    {
        get { lock (_gate) return _changed.Task; }
    }

    internal Task? Watch { get; set; }

    internal SemaphoreSlim Settling { get; } = new(1, 1);

    /// <summary>Whether nothing is open any more, for what nobody closes.</summary>
    internal Func<bool> IsGone { get; init; } = static () => false;

    /// <summary>Called when it is ended, for what does not wait for <see cref="Ended"/>.</summary>
    internal Action<Visit> WhenEnded { get; init; } = static _ => { };

    internal void Change()
    {
        lock (_gate) _changed.TrySetResult();
    }

    internal void ForgetChange()
    {
        lock (_gate)
        {
            if (_changed.Task.IsCompleted) _changed = new(TaskCreationOptions.RunContinuationsAsynchronously);
        }
    }

    /// <summary>End it now. False if it was ended before, which is how it stays.</summary>
    internal bool Finish(End end)
    {
        if (Interlocked.CompareExchange(ref _end, end, null) is not null) return false;
        _ended.TrySetResult();
        _ = _endedToken.CancelAsync();
        Change();
        WhenEnded(this);
        return true;
    }

    internal void Leave() => _ = _over.CancelAsync();
}

/// <summary>Knows what is left of a right.</summary>
internal interface IJudge
{
    /// <summary>Whether it has been decided that <paramref name="visit"/> may be.</summary>
    bool LetIn(Visit visit);

    /// <summary>Whether the link, the key or the sign-in that opened it is good no more; nobody has to be asked.</summary>
    bool Lost(Visit visit);

    /// <summary>Whether it is a viewer's of the session whose tokens were revoked.</summary>
    bool CutOff(Visit visit);

    /// <summary>In how many seconds a link, key or sign-in of it expires; infinity if none does.</summary>
    double GoodForSeconds(Visit visit, double? checkedAt = null);

    /// <summary>
    /// How it ends, if it does. Throws <see cref="NoAnswerException"/>, or whatever else kept
    /// it from finding out.
    /// </summary>
    Task<End?> JudgeAsync(Visit visit);
}

/// <summary>Everything that is open.</summary>
internal sealed class Visits(IJudge judge, IClock clock, Action<string, string> log)
{
    /// <summary>How long whatever is open goes unjudged at most.</summary>
    internal const double RecheckSeconds = 60;

    private readonly Lock _gate = new();
    private readonly Dictionary<string, HashSet<Visit>> _open = new(StringComparer.Ordinal);

    internal IReadOnlyList<Visit> All
    {
        get { lock (_gate) return [.. _open.Values.SelectMany(visits => visits)]; }
    }

    internal IReadOnlyList<Visit> Of(string sessionId)
    {
        lock (_gate) return _open.TryGetValue(sessionId, out var visits) ? [.. visits] : [];
    }

    /// <summary>Somebody is at the door. From here on no change goes past them.</summary>
    internal Visit Open(Visit visit)
    {
        lock (_gate)
        {
            if (!_open.TryGetValue(visit.SessionId, out var visits)) _open[visit.SessionId] = visits = [];
            visits.Add(visit);
        }

        return visit;
    }

    /// <summary>
    /// Have <paramref name="visit"/> watched from now on, if it was let in. Nothing that changed
    /// while it was decided is lost: then it is judged once more before anything goes out to it.
    /// </summary>
    internal async Task SettleAsync(Visit visit)
    {
        if (visit.Watch is not null || visit.End is not null) return;
        await visit.Settling.WaitAsync().ConfigureAwait(false);
        try
        {
            if (visit.Watch is not null || visit.End is not null || !judge.LetIn(visit)) return;
            var patience = new Patience(clock);
            var wait = UntilNext(visit, RecheckSeconds);
            if (visit.Changed.IsCompleted || judge.Lost(visit) || judge.CutOff(visit))
            {
                wait = await LookAsync(visit, patience).ConfigureAwait(false);
            }

            if (visit.End is null) visit.Watch = KeepWatchingAsync(visit, patience, wait);
        }
        finally
        {
            visit.Settling.Release();
        }
    }

    /// <summary>It is known who is there, and they may wait for long before anything is said to them.</summary>
    internal void LookAgainInTime(Visit visit) => _ = LaterAsync(visit, UntilNext(visit, RecheckSeconds));

    /// <summary>It is over.</summary>
    internal void Close(Visit visit)
    {
        lock (_gate)
        {
            if (_open.TryGetValue(visit.SessionId, out var visits) && visits.Remove(visit) && visits.Count == 0)
            {
                _open.Remove(visit.SessionId);
            }
        }

        visit.Leave();
    }

    /// <summary>The session, or the links to it, are not what they were.</summary>
    internal void SessionChanged(string sessionId)
    {
        foreach (var visit in Of(sessionId)) visit.Change();
    }

    /// <summary>What was open is of another session, that had this id before.</summary>
    internal void SessionCreated(string sessionId)
    {
        foreach (var visit in Of(sessionId)) visit.Finish(End.Changed);
    }

    /// <summary>Something is good no more that may have opened anything, such as an API key.</summary>
    internal void RightWithdrawn()
    {
        foreach (var visit in All.Where(judge.Lost)) visit.Change();
    }

    /// <summary>End what viewers have open whose tokens were just revoked; how much that is.</summary>
    internal int ViewersRevoked(string sessionId) =>
        Of(sessionId).Count(visit => judge.CutOff(visit) && visit.Finish(End.Link));

    private static async Task LaterAsync(Visit visit, double seconds)
    {
        await Task.Delay(Pause(seconds), visit.Over).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
        visit.Change();
    }

    // Rounded up, or it would be looked at just before the time and then again.
    private static TimeSpan Pause(double seconds) => TimeSpan.FromMilliseconds(Math.Ceiling(seconds * 1000));

    private double UntilNext(Visit visit, double pause) => Math.Min(pause, judge.GoodForSeconds(visit));

    private async Task KeepWatchingAsync(Visit visit, Patience patience, double wait)
    {
        while (visit.End is null)
        {
            await visit.Changed.WaitAsync(Pause(wait), visit.Over).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            if (visit.Over.IsCancellationRequested) return;
            if (visit.IsGone())
            {
                Close(visit);
                return;
            }

            wait = await LookAsync(visit, patience).ConfigureAwait(false);
        }
    }

    /// <summary>Judge <paramref name="visit"/>, and end it if that is the verdict; how many seconds until the next time.</summary>
    internal async Task<double> LookAsync(Visit visit, Patience patience)
    {
        // Before anybody is asked: what changes meanwhile is asked about again.
        visit.ForgetChange();
        var checkedAt = clock.Wall();
        End? end;
        try
        {
            end = await judge.JudgeAsync(visit).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            var pause = patience.Pause();
            log("warning", $"withdrawal_no_answer session_id={visit.SessionId} door={visit.Door} error={error.GetType().Name} again_in_s={pause}");
            if (pause is null) visit.Finish(End.Unanswered);
            return UntilNext(visit, pause ?? 0);
        }

        patience.Answered();
        if (end is not null && visit.Finish(end))
        {
            log("info", $"withdrawal_ended session_id={visit.SessionId} door={visit.Door} code={end.Code}");
        }

        return Math.Min(RecheckSeconds, judge.GoodForSeconds(visit, checkedAt));
    }
}
