//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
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
/// <para>The one thing it is not is a poll loop. The reference's bridge also
/// drains <c>connector.poll_messages()</c> in the background; ushell produces
/// nothing there but the welcome frames (already drained at start-up) and
/// animation frames, so this port answers input synchronously and leaves the
/// loop out rather than run a thread per session for frames that do not come.</para>
///
/// <para>It is also where the reference's runtime annotates a recorded session
/// (<c>_log_send</c>, <c>_log_snapshot</c>, <c>_scan_output</c>): input on its
/// way to the connector, and every snapshot and <c>term</c> frame on its way
/// out, pass the <see cref="SessionAnnotator"/> when one is given.</para>
/// </summary>
public sealed class LocalWorkerLink : IAbortableBrowserWs
{
    private readonly TermHub _hub;
    private readonly string _workerId;
    private readonly UshellConnector _connector;
    private readonly SessionAnnotator? _annotator;
    private readonly ControlFrameDecoder _decoder = new();

    /// <summary>Serialises decoder + connector, which the hub may reach concurrently.</summary>
    private readonly object _gate = new();
    private bool _isActive;

    internal Func<string, CancellationToken, Task>? SendOverride { get; set; }

    public LocalWorkerLink(TermHub hub, string workerId, UshellConnector connector)
        : this(hub, workerId, connector, null)
    {
    }

    internal LocalWorkerLink(
        TermHub hub, string workerId, UshellConnector connector, SessionAnnotator? annotator)
    {
        _hub = hub;
        _workerId = workerId;
        _connector = connector;
        _annotator = annotator;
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
        lock (_gate) _isActive = true;
        if (!await _hub.Conn.RegisterWorkerAsync(_workerId, this, cancellationToken)
                .ConfigureAwait(false))
        {
            Abort();
            return false;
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

    public bool IsActive
    {
        get { lock (_gate) return _isActive; }
    }

    public void Abort()
    {
        lock (_gate) _isActive = false;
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
        ?? AnswerAndPublishAsync(payload, cancellationToken);

    /// <summary>
    /// Answer one payload, record what its input matched, then publish the
    /// replies: the reference logs (and annotates) a send before the frames it
    /// produced go out.
    /// </summary>
    private async Task AnswerAndPublishAsync(string payload, CancellationToken cancellationToken)
    {
        var annotations = new List<Annotation.Annotation>();
        var responses = Answer(payload, annotations);
        if (_annotator is not null)
        {
            await _annotator.RecordAsync(annotations).ConfigureAwait(false);
        }

        await PublishAsync(responses, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// What the connector answers to one inbound payload. Mirrors the
    /// reference's <c>_process_inbound</c> / <c>_process_control_msg</c>.
    /// </summary>
    private List<Dictionary<string, object?>> Answer(string payload, List<Annotation.Annotation> annotations)
    {
        var responses = new List<Dictionary<string, object?>>();
        lock (_gate)
        {
            if (!_isActive) return responses;
            foreach (var chunk in _decoder.Feed(payload))
            {
                switch (chunk)
                {
                    case DataChunk data:
                        if (_annotator is not null) annotations.AddRange(_annotator.ScanInput(data.Data));
                        responses.AddRange(_connector.HandleInput(data.Data));
                        break;
                    case ControlChunk control:
                        responses.AddRange(AnswerControl(control.Control));
                        break;
                    default:
                        break;
                }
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
            "snapshot_req" => [_connector.GetSnapshot()],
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

    /// <summary>
    /// The reference's <c>_send_outbound_frame</c>: once a frame has gone out,
    /// a snapshot's screen and a <c>term</c> frame's data are scanned as "read".
    /// </summary>
    private async Task AnnotateOutboundAsync(string type, Dictionary<string, object?> frame)
    {
        if (_annotator is null) return;
        var annotations = type switch
        {
            "snapshot" => _annotator.ScanSnapshot(frame),
            "term" => _annotator.ScanOutput(frame.TryGetValue("data", out var data) ? data?.ToString() ?? "" : ""),
            _ => [],
        };
        await _annotator.RecordAsync(annotations).ConfigureAwait(false);
    }

    /// <summary>
    /// Put the worker's frames where a WebSocket worker's would have gone:
    /// snapshots become the hub's last snapshot, terminal output becomes a
    /// <c>term</c> event, and every frame is fanned out to the browsers —
    /// the same three things <c>HandleWorkerWs</c> does with what it reads.
    /// </summary>
    private async Task PublishAsync(
        IReadOnlyList<Dictionary<string, object?>> frames, CancellationToken cancellationToken)
    {
        foreach (var frame in frames)
        {
            var type = frame.TryGetValue("type", out var t) ? t?.ToString() ?? "term" : "term";
            var shown = frame;
            bool accepted;
            if (type == "snapshot")
            {
                var committed = _hub.Conn.CommitSnapshot(_workerId, this, frame);
                accepted = committed is not null;
                shown = committed ?? frame;
            }
            else if (type == "term")
            {
                accepted = _hub.Conn.TryAppendWorkerEvent(_workerId, this, "term", new Dictionary<string, object?>
                {
                    ["data"] = frame.TryGetValue("data", out var data) ? data : "",
                });
            }
            else accepted = _hub.Conn.TryAcceptWorkerFrame(_workerId, this);

            if (!accepted) return;
            await _hub.Conn.BroadcastToBrowsersAsync(_workerId, shown, cancellationToken).ConfigureAwait(false);
            await AnnotateOutboundAsync(type, frame).ConfigureAwait(false);
        }
    }
}
