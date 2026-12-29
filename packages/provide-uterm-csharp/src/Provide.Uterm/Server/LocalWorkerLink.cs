//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;
using Provide.Uterm.Connectors;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Shell;

namespace Provide.Uterm.Server;

/// <summary>
/// A running session's connector, presented to the hub as a worker.
///
/// The reference's <c>HostedSessionRuntime</c> is a worker: it starts the
/// session's connector and then dials <c>/ws/worker/{id}/term</c> on its own
/// server, so from the hub's side a configured session is indistinguishable
/// from one an external worker attached (<c>server/runtime.py: _run</c> and
/// <c>_bridge_session</c>). That is the whole reason
/// <c>POST /worker/{id}/hijack/acquire</c> mints a lease against a session
/// nobody attached by hand — the lease is taken out against a worker that is
/// really there, and the pause it sends is really delivered.
///
/// This link is that same bridge with the socket taken out: the hub holds it as
/// the worker's <see cref="IWorkerWs"/>, so every byte the hub writes to the
/// worker — the pause on acquire, keys under a lease, a step, the resume on
/// release — arrives on exactly the wire format a WebSocket worker would have
/// received, and is answered by the same connector calls the reference's bridge
/// makes. Nothing here fakes a lease: a hub that has no link registered still
/// refuses with <c>no_worker</c>.
///
/// <para>A connector with another side is read as long as it has one
/// (<see cref="ServeAsync"/>), in turn with what is answered, so that all frames go out in
/// their order. The others say nothing by themselves but the frames of an animation, which
/// they hand over as they come.</para>
///
/// <para>As with a socket, the hub does not wait for what a payload makes the worker
/// do: a send that waited for a command that asks the web would pass the hub's time limit
/// for a send, and the hub would give the worker up for dead. It waits only as long as an
/// answer at once takes (<see cref="AtOnce"/>), so that what is typed is mostly answered
/// when the send returns. Payloads are answered in their order.</para>
///
/// <para>It is also where the reference's runtime records a session: input on its
/// way to the connector, and every frame on its way out, pass the
/// <see cref="SessionRecorder"/> when one is given.</para>
/// </summary>
public sealed class LocalWorkerLink : IAbortableBrowserWs
{
    private readonly TermHub _hub;
    private readonly string _workerId;
    private readonly IHostedConnector _connector;
    private readonly SessionRecorder? _recorder;
    private readonly ControlFrameDecoder _decoder = new();

    /// <summary>How long a send waits for the answer.</summary>
    internal static readonly TimeSpan AtOnce = TimeSpan.FromMilliseconds(250);

    /// <summary>The most text that waits behind a command before a send waits for its turn.</summary>
    internal const int MaxWaitingChars = 1 << 20;

    /// <summary>Guards the order of the payloads: the hub may send concurrently.</summary>
    private readonly object _gate = new();
    private readonly CancellationTokenSource _ended = new();
    private Task _answered = Task.CompletedTask;
    private long _waitingChars;
    private volatile bool _isActive;
    private volatile bool _isReplaced;

    internal Func<string, CancellationToken, Task>? SendOverride { get; set; }

    public LocalWorkerLink(TermHub hub, string workerId, IHostedConnector connector)
        : this(hub, workerId, connector, null)
    {
    }

    internal LocalWorkerLink(
        TermHub hub, string workerId, IHostedConnector connector, SessionRecorder? recorder)
    {
        _hub = hub;
        _workerId = workerId;
        _connector = connector;
        _recorder = recorder;
    }

    /// <summary>
    /// Register with the hub and publish what the reference's bridge publishes
    /// the moment it is connected: the session's input mode, then a snapshot
    /// (<c>_bridge_session</c>'s first two sends). The snapshot is what makes
    /// <c>GET /worker/{id}/hijack/{lease}/snapshot</c> answer a real screen
    /// instead of the empty placeholder the route falls back to.
    ///
    /// Returns false when the hub would not take the worker (its
    /// <c>max_workers</c> ceiling), leaving the session running but unattached —
    /// the same refusal a WebSocket worker would have met.
    /// </summary>
    public async Task<bool> AttachAsync(string inputMode, CancellationToken cancellationToken = default)
    {
        _isActive = true;
        if (!await _hub.Conn.RegisterWorkerAsync(_workerId, this, cancellationToken)
                .ConfigureAwait(false))
        {
            Abort();
            return false;
        }

        if (_recorder is not null)
        {
            var started = new List<Event>();
            _recorder.Started(started);
            await _recorder.WriteAsync(started).ConfigureAwait(false);
        }

        var opening = new List<Dictionary<string, object?>>(_connector.SetMode(inputMode)) { _connector.GetSnapshot() };
        await PublishAsync(opening, cancellationToken).ConfigureAwait(false);
        if (_hub.Conn.TryAcceptWorkerFrame(_workerId, this))
        {
            await _hub.Conn.BroadcastToBrowsersAsync(
                _workerId,
                new Dictionary<string, object?>
                {
                    ["type"] = "worker_connected",
                    ["worker_id"] = _workerId,
                    ["ts"] = ShellFrames.NowTs(),
                },
                cancellationToken).ConfigureAwait(false);
        }
        return true;
    }

    /// <summary>
    /// Take the worker away again, as a dropped WebSocket would: those who watch are
    /// told, and with nobody watching the hub keeps nothing of it.
    /// </summary>
    public async Task DetachAsync()
    {
        Abort();
        await _hub.Conn.ReconcileWorkerDisconnectAsync(_workerId, this).ConfigureAwait(false);
        _hub.Router.PruneIfIdle(_workerId);
    }

    public bool IsActive => _isActive;

    /// <summary>Another worker of the session stands now.</summary>
    void IWorkerWs.Replaced()
    {
        _isReplaced = true;
        Abort();
    }

    /// <summary>Show what the connector's other side says until something ends that, and return what.</summary>
    internal async Task<LinkEnd> ServeAsync(CancellationToken cancellationToken)
    {
        using var over = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _ended.Token);
        try
        {
            if (_connector is not IPolledConnector polled) await Task.Delay(Timeout.Infinite, over.Token).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            else
            {
                do await polled.WaitForOutputAsync(over.Token).ConfigureAwait(false);
                while (await TellAsync(_ => polled.Poll()).ConfigureAwait(false));
                return LinkEnd.UpstreamEnded;
            }
        }
        catch (OperationCanceledException) when (over.IsCancellationRequested)
        {
            // By whom is said below.
        }

        return cancellationToken.IsCancellationRequested ? LinkEnd.Stopped : _isReplaced ? LinkEnd.Replaced : LinkEnd.Dropped;
    }

    /// <summary>
    /// Ask the connector for something when what came before is answered, and show what it
    /// gives. Returns whether it still has another side.
    /// </summary>
    internal async Task<bool> TellAsync(Func<IHostedConnector, IReadOnlyList<Dictionary<string, object?>>> ask)
    {
        var (before, turn) = TakeTurn();
        await before.ConfigureAwait(false);
        try
        {
            await PublishAsync(ask(_connector), CancellationToken.None).ConfigureAwait(false);
            return _connector.IsConnected();
        }
        finally
        {
            turn.SetResult();
        }
    }

    /// <summary>Record what ended this connection of a session that goes on.</summary>
    internal async Task RecordFailureAsync(string error)
    {
        if (_recorder is null) return;
        var entries = new List<Event>();
        _recorder.Failed(error, entries);
        await _recorder.WriteAsync(entries).ConfigureAwait(false);
    }

    /// <summary>The next place in the order of what is answered: what it comes after, and what to end it with.</summary>
    private (Task Before, TaskCompletionSource Turn) TakeTurn()
    {
        var turn = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (_gate)
        {
            var before = _answered;
            _answered = turn.Task;
            return (before, turn);
        }
    }

    /// <summary>The worker is gone: a command under way ends, and its answer goes nowhere.</summary>
    public void Abort()
    {
        _isActive = false;
        _ = _ended.CancelAsync();
    }

    /// <summary>
    /// The hub writing to the worker. The payload is whatever a WebSocket worker
    /// would have received: control frames from
    /// <c>ConnectionManager.SendWorkerAsync</c>, or raw terminal bytes from
    /// <c>SendRestInputAsync</c> — which is why it is decoded rather than
    /// assumed to be one or the other.
    /// </summary>
    public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
        SendOverride?.Invoke(payload, cancellationToken)
        ?? HandOverAsync(payload, cancellationToken);

    private async Task HandOverAsync(string payload, CancellationToken cancellationToken)
    {
        var (before, turn) = TakeTurn();
        var crowded = Interlocked.Add(ref _waitingChars, payload.Length) > MaxWaitingChars;
        var published = AnswerAndPublishAsync(before, turn, payload);
        try
        {
            await published.WaitAsync(crowded ? Timeout.InfiniteTimeSpan : AtOnce, cancellationToken).ConfigureAwait(false);
        }
        catch (TimeoutException) when (!published.IsCompleted)
        {
            // It goes on by itself. As of a socket, nobody then hears how it ended.
        }
    }

    /// <summary>
    /// Answer one payload when those <paramref name="before"/> it are answered, record it, then
    /// publish the replies: the reference logs a send before the frames it produced go out.
    /// The next one's <paramref name="turn"/> comes once they are out, or its replies could pass them.
    /// </summary>
    private async Task AnswerAndPublishAsync(Task before, TaskCompletionSource turn, string payload)
    {
        await before.ConfigureAwait(false);
        try
        {
            var entries = new List<Event>();
            var responses = await AnswerAsync(payload, entries).ConfigureAwait(false);
            if (_recorder is not null)
            {
                await _recorder.WriteAsync(entries).ConfigureAwait(false);
            }

            await PublishAsync(responses, CancellationToken.None).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!_isActive)
        {
            // The worker left in the middle of a command.
        }
        finally
        {
            Interlocked.Add(ref _waitingChars, -payload.Length);
            turn.SetResult();
        }
    }

    /// <summary>
    /// What the connector answers to one inbound payload. Mirrors the
    /// reference's <c>_process_inbound</c> / <c>_process_control_msg</c>.
    /// </summary>
    private async Task<List<Dictionary<string, object?>>> AnswerAsync(string payload, List<Event> entries)
    {
        var responses = new List<Dictionary<string, object?>>();
        if (!_isActive) return responses;
        _recorder?.Received(payload, entries);
        foreach (var chunk in _decoder.Feed(payload))
        {
            switch (chunk)
            {
                case DataChunk data:
                    _recorder?.Typed(data.Data, entries);
                    responses.AddRange(await _connector.AnswerInputAsync(data.Data, _ended.Token).ConfigureAwait(false));
                    break;
                case ControlChunk control:
                    _recorder?.Commanded(control.Control, entries);
                    responses.AddRange(AnswerControl(control.Control));
                    break;
                default:
                    break;
            }
        }

        return responses;
    }

    /// <summary>One decoded control message, dispatched as the reference dispatches it.</summary>
    private IReadOnlyList<Dictionary<string, object?>> AnswerControl(Dictionary<string, object?> message)
    {
        var type = message.TryGetValue("type", out var t) ? t?.ToString() : null;
        return type switch
        {
            "snapshot_req" => [AnswerTo(message, _connector.GetSnapshot())],
            "analyze_req" =>
            [
                new Dictionary<string, object?>
                {
                    ["type"] = "analysis",
                    ["formatted"] = _connector.GetAnalysis(),
                    ["ts"] = ShellFrames.NowTs(),
                },
            ],
            "control" => _connector.HandleControl(
                message.TryGetValue("action", out var action) ? action?.ToString() ?? "" : ""),
            _ => [],
        };
    }

    /// <summary>A screen as the answer to a question: with its id, if it has one.</summary>
    private static Dictionary<string, object?> AnswerTo(Dictionary<string, object?> question, Dictionary<string, object?> screen)
    {
        return question.GetValueOrDefault("req_id") is { } id
            ? new Dictionary<string, object?>(screen) { ["req_id"] = id }
            : screen;
    }

    /// <summary>
    /// Put the worker's frames where a WebSocket worker's would have gone:
    /// snapshots become the hub's last snapshot, terminal output becomes a
    /// <c>term</c> event, a hello says who may type, and every other frame is fanned out to the browsers —
    /// the same things <c>HandleWorkerWs</c> does with what it reads. Returns whether
    /// the hub still takes them from this worker.
    /// </summary>
    private async Task<bool> PublishAsync(
        IReadOnlyList<Dictionary<string, object?>> frames, CancellationToken cancellationToken)
    {
        foreach (var frame in frames)
        {
            var type = frame.TryGetValue("type", out var t) ? t?.ToString() ?? "term" : "term";
            if (type == "worker_hello")
            {
                // For the hub, which tells the browsers what it makes of it: a session that somebody
                // watched before it ran says there for the first time who may type.
                var (isCurrent, isApplied) = _hub.Conn.SetWorkerHelloFrame(_workerId, this, (string)frame["input_mode"]!);
                if (!isCurrent) return false;
                if (isApplied) await _hub.Conn.BroadcastHijackStateAsync(_workerId, cancellationToken).ConfigureAwait(false);
                continue;
            }

            var shown = frame;
            var isForOne = false;
            bool accepted;
            if (type == "snapshot")
            {
                // The id of the question is for the hub, and for no browser.
                shown = new Dictionary<string, object?>(frame);
                isForOne = shown.Remove("req_id", out var id) && ScreenForOne.IsForThoseWhoWait(id);
                var committed = isForOne ? null : _hub.Conn.CommitSnapshot(_workerId, this, shown);
                accepted = isForOne ? _hub.Conn.TryAcceptWorkerFrame(_workerId, this) : committed is not null;
                shown = committed ?? shown;
            }
            else if (type == "term")
            {
                accepted = _hub.Conn.TryAppendWorkerEvent(_workerId, this, "term", new Dictionary<string, object?>
                {
                    ["data"] = frame.TryGetValue("data", out var data) ? data : "",
                });
            }
            else accepted = _hub.Conn.TryAcceptWorkerFrame(_workerId, this);

            if (!accepted) return false;
            // Before anybody sees the frame: the answer to a password prompt in it is recorded masked.
            var entries = new List<Event>();
            _recorder?.Sent(type, frame, entries);
            if (isForOne) await _hub.Screens.ShowAsync(_workerId, this, shown, cancellationToken).ConfigureAwait(false);
            else await _hub.Conn.BroadcastToBrowsersAsync(_workerId, shown, cancellationToken).ConfigureAwait(false);
            if (_recorder is not null) await _recorder.WriteAsync(entries).ConfigureAwait(false);
        }

        return true;
    }
}

/// <summary>What ended a <see cref="LocalWorkerLink"/>.</summary>
internal enum LinkEnd
{
    /// <summary>The session was stopped.</summary>
    Stopped,

    /// <summary>The other side of the connector has ended, and all it said was shown.</summary>
    UpstreamEnded,

    /// <summary>Another worker took the session over.</summary>
    Replaced,

    /// <summary>The hub let go of it.</summary>
    Dropped,
}
