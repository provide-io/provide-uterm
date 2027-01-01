//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>What becomes of the frames a worker sends. Python's <c>websockets_worker.py</c>.</summary>
public sealed partial class UtermServer
{
    /// <summary>Register the connection of a worker or a tunnel; if that is refused, close it and return false.</summary>
    private async Task<bool> TakesWorkerAsync(string workerId, IWorkerWs worker, WebSocket ws, long arrival, CancellationToken cancellationToken)
    {
        try
        {
            if (await _deps.Hub.Conn.RegisterWorkerAsync(workerId, worker, cancellationToken, arrival).ConfigureAwait(false)) return true;
            await WebSocketCloseHandler.CloseAndTerminateAsync(ws, WebSocketCloseStatus.PolicyViolation, "worker registration rejected")
                .ConfigureAwait(false);
        }
        catch (WorkerReplacedException)
        {
            _deps.Hub.Log("info", $"worker_replaced_before_registration worker_id={workerId}");
            await WebSocketCloseHandler.CloseAndTerminateAsync(ws, ReplacedCode, ReplacedReason).ConfigureAwait(false);
        }

        return false;
    }

    /// <summary>What a worker is told that does not stand any more. It does not come back after that.</summary>
    private const WebSocketCloseStatus ReplacedCode = (WebSocketCloseStatus)4409;

    private const string ReplacedReason = "another connection of this worker took over";

    /// <summary>Close the socket of a worker that is through; it hears that another stands only if one does.</summary>
    private Task CloseWorkerAsync(string workerId, WebSocket ws) => _deps.Hub.Registry.Get(workerId)?.WorkerWs is null
        ? WebSocketCloseHandler.CloseAndTerminateAsync(ws, WebSocketCloseStatus.NormalClosure, "bye")
        : WebSocketCloseHandler.CloseAndTerminateAsync(ws, ReplacedCode, ReplacedReason);

    /// <summary>
    /// Apply one already-decoded frame from the normal worker transport. False when the
    /// worker is to be heard no more: another took its place, or it was refused.
    /// </summary>
    internal async Task<bool> ProcessWorkerChunkAsync(
        string workerId,
        IWorkerWs worker,
        Chunk chunk,
        CancellationToken cancellationToken = default)
    {
        if (chunk is ControlChunk control)
        {
            if (!_deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker)) return false;
            var type = control.Control.GetValueOrDefault("type");
            if (type is "worker_hello")
            {
                return await ApplyWorkerHelloAsync(workerId, worker, control.Control, cancellationToken).ConfigureAwait(false);
            }

            // What this server does not know is for no browser to see either.
            return !WorkerFrame.Known(type)
                || await HandOnAsync(workerId, worker, control.Control, cancellationToken).ConfigureAwait(false);
        }

        if (chunk is not DataChunk data || string.IsNullOrEmpty(data.Data))
        {
            return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
        }

        if (!_deps.Hub.Conn.TryAppendWorkerEvent(
                workerId,
                worker,
                "term",
                new Dictionary<string, object?> { ["data"] = data.Data }))
        {
            return false;
        }
        await RecordExternalAsync(workerId, worker, "term", new() { ["data"] = data.Data }).ConfigureAwait(false);
        await _deps.Hub.Conn.BroadcastToBrowsersAsync(
            workerId,
            new Dictionary<string, object?>
            {
                ["type"] = "term",
                ["data"] = data.Data,
                ["ts"] = _clock.Wall(),
            },
            cancellationToken).ConfigureAwait(false);
        return true;
    }

    /// <summary>
    /// Show the browsers a frame, once it is certain that they can use it. One bad frame
    /// ends neither the session nor those who watch it, unless the configuration has it so.
    /// </summary>
    private async Task<bool> HandOnAsync(
        string workerId, IWorkerWs worker, Dictionary<string, object?> sent, CancellationToken cancellationToken)
    {
        if (WorkerFrame.Build(sent, _clock.Wall(), out var wrong) is not { } frame)
        {
            _deps.Hub.Metric("ws_worker_frame_invalid_total", 1);
            if (_deps.Hub.WorkerFrameOnInvalid != "reject")
            {
                _deps.Hub.Log("debug", $"ws_worker_frame_invalid_drop worker_id={workerId} error={wrong}");
                return true;
            }

            _deps.Hub.Log("warning", $"ws_worker_frame_invalid_reject worker_id={workerId} error={wrong}");
            return await RefuseWorkerAsync(
                worker, new() { ["type"] = "error", ["reason"] = "invalid_frame" },
                WebSocketCloseStatus.InvalidMessageType).ConfigureAwait(false);
        }

        if (_deps.Hub.OutputPolicyGate is not null) frame.Remove("ansi_repaint");
        if (frame["type"] is WorkerFrame.Snapshot)
        {
            if (Hub.ScreenForOne.IsForThoseWhoWait(sent.GetValueOrDefault("req_id")))
            {
                if (!await _deps.Hub.Screens.ShowAsync(workerId, worker, frame, cancellationToken).ConfigureAwait(false)) return false;
                await RecordExternalAsync(workerId, worker, "snapshot", frame).ConfigureAwait(false);
                return true;
            }

            if (_deps.Hub.Conn.CommitSnapshot(workerId, worker, frame) is not { } committed) return false;
            frame = committed;
            await RecordExternalAsync(workerId, worker, "snapshot", frame).ConfigureAwait(false);
        }
        else if (frame["type"] is WorkerFrame.Status
            && !_deps.Hub.Conn.TryAppendWorkerEvent(workerId, worker, "worker_status", new() { ["status"] = frame }, isActivity: false))
        {
            return false;
        }

        await _deps.Hub.Conn.BroadcastToBrowsersAsync(workerId, frame, cancellationToken).ConfigureAwait(false);
        return true;
    }

    /// <summary>
    /// Tell a worker why it is refused, and close it. Always false. A worker that takes
    /// nothing any more is ended by whoever reads its socket.
    /// </summary>
    private async Task<bool> RefuseWorkerAsync(IWorkerWs worker, Dictionary<string, object?> error, WebSocketCloseStatus status)
    {
        try
        {
            using var limit = new CancellationTokenSource(_deps.Hub.BrowserSendTimeout);
            await worker.SendTextAsync(ControlChannelCodec.EncodeControlFrame(error), limit.Token).ConfigureAwait(false);
            if (worker is BrowserWsConn socket)
            {
                await socket.CloseOutputAsync(status, (string)error["reason"]!).ConfigureAwait(false);
            }
        }
        catch (Exception ex) when (ex is WebSocketException or OperationCanceledException)
        {
            _deps.Hub.Log("debug", $"ws_worker_refusal_unsent error={ex.Message}");
        }

        return false;
    }

    /// <summary>
    /// Apply a worker's <c>worker_hello</c> frame: its announced input mode and
    /// negotiated protocol version.
    /// </summary>
    /// <remarks>
    /// An unrecognised <c>input_mode</c> is counted and ignored rather than
    /// refused, as the reference does — a worker that announces nonsense is not
    /// a reason to drop a working session. A refused mode change is counted too,
    /// because it means an operator's decision held against a reconnect and
    /// somebody watching needs to see that rather than infer it.
    ///
    /// Both are logged as well as counted, through <see cref="TermHubConfig.OnLog"/>
    /// — see there for why a counter alone was not enough to debug a stuck session.
    /// </remarks>
    private async Task<bool> ApplyWorkerHelloAsync(
        string workerId,
        IWorkerWs worker,
        Dictionary<string, object?> hello,
        CancellationToken cancellationToken)
    {
        var (least, most) = ProtocolContracts.ParseClientRange(hello);
        var (version, agreed) = ProtocolContracts.NegotiateProtocolVersion(least, most);
        if (!agreed)
        {
            const int min = ProtocolContracts.MinProtocolVersion, max = ProtocolContracts.MaxProtocolVersion;
            _deps.Hub.Log("warning", $"worker_hello_protocol_mismatch worker_id={workerId} client=[{least},{most}] server=[{min},{max}]");
            return await RefuseWorkerAsync(
                worker,
                new()
                {
                    ["type"] = "error",
                    ["reason"] = "protocol_mismatch",
                    ["client_min"] = least,
                    ["client_max"] = most,
                    ["server_min"] = min,
                    ["server_max"] = max,
                },
                WebSocketCloseStatus.ProtocolError).ConfigureAwait(false);
        }

        var mode = hello.GetValueOrDefault("input_mode");
        if (mode is not (InputModes.Hijack or InputModes.Open))
        {
            if (mode is not null)
            {
                _deps.Hub.Metric("worker_hello_invalid_mode_total", 1);
                _deps.Hub.Log("warning", $"worker_hello_invalid_mode worker_id={workerId} "
                    + $"input_mode='{mode}' — expected 'hijack' or 'open', ignoring");
            }

            return true;
        }

        if (ExternalSession(workerId)) mode = InputModes.Hijack;
        var result = _deps.Hub.Conn.SetWorkerHelloFrame(workerId, worker, (string)mode, version);
        if (result.Applied)
        {
            await _deps.Hub.Conn.BroadcastHijackStateAsync(workerId, cancellationToken).ConfigureAwait(false);
        }

        // No `else` counting the refusal: `SetWorkerHello` counts its own
        // decision, and counting it here as well would double every refusal
        // that arrives over this route.
        return result.Current;
    }
}
