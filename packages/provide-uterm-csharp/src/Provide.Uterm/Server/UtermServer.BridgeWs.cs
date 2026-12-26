//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Server;

// UtermServer: browser/worker WebSocket endpoints and the browser WS connection adapter.
public sealed partial class UtermServer
{
    private async Task HandleBrowserWs(HttpContext ctx, string workerId)
    {
        if (!ctx.WebSockets.IsWebSocketRequest)
        {
            ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
            return;
        }

        if (!SafeId.IsMatch(workerId))
        {
            ctx.Response.StatusCode = StatusCodes.Status422UnprocessableEntity;
            return;
        }

        // UTERM_TEST_MODE=1: multi-backend Playwright e2e — admin for any worker_id.
        var testMode = string.Equals(
            Environment.GetEnvironmentVariable("UTERM_TEST_MODE"), "1", StringComparison.Ordinal);
        Principal p;
        string? role;
        var onlyWatches = false;
        if (testMode && !CameThroughGateway(ctx))
        {
            p = new Principal { SubjectId = "test-admin", Roles = StringSet.Of("admin") };
            role = "admin";
        }
        else
        {
            p = await Authenticate(ctx).ConfigureAwait(false);

            // Before the lookup, so that nobody who has not signed in can tell a session that
            // exists from one that does not. A public session is for whoever has signed in.
            if (string.Equals(p.SubjectId, "anonymous", StringComparison.Ordinal))
            {
                await RefuseHandshakeAsync(ctx, StatusCodes.Status401Unauthorized, "authentication required").ConfigureAwait(false);
                return;
            }

            var session = _deps.Registry.TryGetDefinition(workerId, out var defined) ? defined : null;
            try
            {
                (role, onlyWatches) = await Task.Run(() => RoleAtTerminal(p, session)).WaitAsync(RoleLimit).ConfigureAwait(false);
            }
            catch (TimeoutException)
            {
                // Nobody has said that they may not, so it is no 403: they may ask again.
                _deps.Hub.Log("warning", $"resolve_browser_role_timeout worker_id={workerId}");
                _deps.Metrics.Increment("browser_role_resolution_timeout", 1);
                await RefuseHandshakeAsync(ctx, StatusCodes.Status503ServiceUnavailable, "browser role resolution failed").ConfigureAwait(false);
                return;
            }

            if (role is null)
            {
                // The caller may not see the session, or nobody registered the worker and he
                // may not watch such a one. The answer is the same for both, and whether or
                // not a worker of that name is connected.
                await RefuseHandshakeAsync(ctx, StatusCodes.Status403Forbidden, "insufficient privileges").ConfigureAwait(false);
                return;
            }

            LetIn(ctx, grounds => grounds with { Role = role, OnlyWatches = onlyWatches, Adhoc = session is null });
        }

        using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
        var conn = OpenBrowserConn(workerId, ws, p, role, onlyWatches, VisitOf(ctx)?.Grounds.LinkToken ?? "");
        // Match Python/Go: register, then hello from registry state + immediate hijack_state.
        Dictionary<string, object?> state;
        try
        {
            state = _deps.Hub.Conn.RegisterBrowser(
                workerId, conn, role, deferBroadcast: true, principal: IsStranger(p) ? null : p.Identity);
        }
        catch (BrowserRegistrationException ex)
        {
            LeaveDeck(workerId, conn);
            await PutAwayAsync(workerId, conn).ConfigureAwait(false);
            await WebSocketCloseHandler.CloseAndTerminateAsync(
                    ws, (WebSocketCloseStatus)ex.CloseCode, ex.Message)
                .ConfigureAwait(false);
            return;
        }

        try
        {
            if (_deps.BrowserSetupHook is not null)
            {
                await _deps.BrowserSetupHook().ConfigureAwait(false);
            }

            // The screen as of the registration, for which nothing that is broadcast from
            // then on may be lost.
            var screen = await _deps.Hub.ShownToAsync(
                (Dictionary<string, object?>?)state["initial_snapshot"],
                _deps.Hub.PreparePolicyContext(workerId, conn, "output"),
                ctx.RequestAborted).ConfigureAwait(false);
            var resumeToken = await _resumeTokens.MintAsync(workerId, role, conn.Holder).ConfigureAwait(false);
            await BindResumeTokenAsync(conn, resumeToken).ConfigureAwait(false);
            var hello = BrowserHello(workerId, role, state, resumeToken);
            var deck = _deps.Registry.TryGetDefinition(workerId, out var currentDefinition) ? currentDefinition
                : new ServerConfig.SessionDefinition { Presence = true };
            if (!onlyWatches && deck.Presence) hello["presence_enabled"] = true;
            await conn.SendTextAsync(ControlChannelCodec.EncodeControlFrame(hello), ctx.RequestAborted).ConfigureAwait(false);
            // Per-browser owner="me"/"other" — required for second-browser tests.
            var hijackState = _deps.Hub.Router.HijackStateMsgFor(workerId, conn);
            await conn.SendTextAsync(
                ControlChannelCodec.EncodeControlFrame(hijackState),
                ctx.RequestAborted).ConfigureAwait(false);

            // DeckMux: presence_sync on join (+ fan-out when others present).
            // Whoever only watches is not one of the people, and is not told of them.
            if (!onlyWatches && deck.Presence)
            {
                // In a browser test every tab is somebody of its own, though all have one login.
                var known = Environment.GetEnvironmentVariable("UTERM_TEST_MODE") != "1";
                var presenceSync = await _deckMux.OnBrowserConnectAsync(
                    workerId, conn, role, known ? p : null, ctx.RequestAborted).ConfigureAwait(false);
                JoinDeck(workerId, conn, (string)presenceSync["your_id"]!, deck);
                await conn.SendTextAsync(
                    ControlChannelCodec.EncodeControlFrame(presenceSync),
                    ctx.RequestAborted).ConfigureAwait(false);
            }

            if (screen is not null)
            {
                await conn.SendTextAsync(ControlChannelCodec.EncodeControlFrame(screen), ctx.RequestAborted).ConfigureAwait(false);
            }

            // That one may be old, and there may be none.
            await _deps.Hub.Screens.RequestAsync(workerId, conn, ctx.RequestAborted).ConfigureAwait(false);

            try
            {
                await _deps.Hub.Conn.ActivateBrowserBroadcastsAsync(workerId, conn, ctx.RequestAborted)
                    .ConfigureAwait(false);
            }
            catch (BrowserRegistrationException ex)
            {
                await conn.CloseOutputAsync((WebSocketCloseStatus)ex.CloseCode, ex.Message).ConfigureAwait(false);
                return;
            }

            await _deps.Hub.ShowPendingApprovalsAsync(workerId, conn, role, ctx.RequestAborted).ConfigureAwait(false);

            // One budget per connection, built here rather than on the hub: the
            // reference builds both buckets inside its WebSocket handler, and sharing
            // them per worker would let one browser starve every other viewer of the
            // same session.
            var budget = new BrowserBudget(
                new TokenBucket(_deps.Hub.BrowserRateLimitPerSec, clock: _clock),
                new TokenBucket(_deps.Hub.BrowserControlRateLimitPerSec, clock: _clock));
            var decoder = new ControlFrameDecoder(new DecoderOptions
            {
                MaxControlPayloadBytes = _deps.Hub.MaxWsMessageBytes,
                MaxBufferBytes = _deps.Hub.MaxWsMessageBytes,
            });

            while (ws.State == WebSocketState.Open)
            {
                WebSocketMessage message;
                var reading = WebSocketMessageReader.ReadAsync(
                    ws, _deps.Hub.MaxWsMessageBytes, ctx.RequestAborted, _browserFragmentObserved);
                try
                {
                    message = await reading.WaitAsync(_deps.Hub.WsIdleTimeout).ConfigureAwait(false);
                }
                catch (TimeoutException)
                {
                    _deps.Hub.Log("info", $"ws_browser_idle_timeout worker_id={workerId}");
                    _ = reading.ContinueWith(static read => _ = read.Exception, TaskScheduler.Default);
                    await conn.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "").ConfigureAwait(false);
                    break;
                }
                catch (WebSocketMessageException ex)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(ws, ex.CloseStatus, ex.Message)
                        .ConfigureAwait(false);
                    break;
                }

                if (message.IsClose)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(
                            ws,
                            message.CloseStatus ?? WebSocketCloseStatus.NormalClosure,
                            message.CloseStatusDescription)
                        .ConfigureAwait(false);
                    break;
                }
                IReadOnlyList<Chunk> chunks;
                try
                {
                    chunks = decoder.FeedBytes(
                        message.Payload, preserveRawData: message.MessageType == WebSocketMessageType.Binary);
                }
                catch (ProtocolException ex)
                {
                    _deps.Hub.Log("warning", $"ws_browser_bad_stream worker_id={workerId}: {ex.Message}");
                    await conn.CloseOutputAsync(WebSocketCloseStatus.InvalidMessageType, ex.Message).ConfigureAwait(false);
                    break;
                }

                foreach (var chunk in chunks)
                {
                    await HandleBrowserChunkAsync(workerId, conn, chunk, budget, ctx.RequestAborted).ConfigureAwait(false);
                }
            }
        }
        finally
        {
            LeaveDeck(workerId, conn);
            await PutAwayAsync(workerId, conn).ConfigureAwait(false);
            // A session is idle from when the last one left, however long nothing was said.
            _deps.Hub.State.TouchActivity(workerId);
            var ownershipVersion = _deps.Hub.Conn.CleanupBrowser(workerId, conn);
            // Make the single-use token reclaimable before the worker resume
            // can block. A matching reclaim coordinates with that in-flight
            // resume through the hub reservation.
            await FinishResumeTokenAsync(conn, ownershipVersion).ConfigureAwait(false);
            if (ownershipVersion is not null)
            {
                _ = await _deps.Hub.Conn.ResumeWorkerIfOwnershipUnchangedAsync(
                    workerId,
                    ownershipVersion.Value,
                    new Dictionary<string, object?>
                    {
                        ["type"] = "control",
                        ["action"] = "resume",
                        ["source"] = "dashboard",
                        ["ts"] = _clock.Wall(),
                    },
                    CancellationToken.None).ConfigureAwait(false);
            }
            // Neither call can throw: both fan out through the hub's bounded
            // per-browser sends, which absorb peer failures, and
            // CancellationToken.None leaves nothing to cancel.
            await _deckMux.OnBrowserDisconnectAsync(workerId, conn, CancellationToken.None)
                .ConfigureAwait(false);

            // Fan out released state when the owner drops, matching Python/Go cleanup.
            await _deps.Hub.BroadcastHijackStateAsync(workerId, CancellationToken.None)
                .ConfigureAwait(false);

            RemoveOnceAbandoned(workerId);

            // A worker nobody registered leaves no state once nobody is there.
            if (!_deps.Registry.TryGetDefinition(workerId, out _))
            {
                _deps.Hub.Router.PruneIfIdle(workerId);
            }

            await WebSocketCloseHandler.CloseAndTerminateAsync(
                    ws, WebSocketCloseStatus.NormalClosure, "bye")
                .ConfigureAwait(false);
        }
    }

    /// <summary>A browser connection's two rate budgets, one per kind of frame.</summary>
    /// <remarks>
    /// Built per connection, as the reference builds them inside its WebSocket
    /// handler. Sharing them per worker would let one browser starve every other
    /// viewer of the same session.
    /// </remarks>
    private sealed record BrowserBudget(TokenBucket Input, TokenBucket Control);

    private async Task HandleBrowserChunkAsync(
        string workerId, BrowserWsConn conn, Chunk chunk, BrowserBudget budget, CancellationToken ct)
    {
        if (!_deps.Hub.Conn.IsBrowserRegistered(workerId, conn)) return;

        // A text is typed, as a message that says so is.
        var message = chunk is ControlChunk ctrl
            ? ctrl.Control
            : new Dictionary<string, object?> { ["type"] = "input", ["data"] = ((DataChunk)chunk).Data };
        var mtype = message.TryGetValue("type", out var t) ? t?.ToString() : null;

        // Two budgets, checked before anything acts on the frame. `input`
        // is the keystroke path into somebody's terminal and gets the
        // larger allowance; every other control frame shares a tighter
        // one, so neither kind of traffic can starve the other.
        //
        // Over budget the frame is *dropped* and the caller told, not
        // disconnected: closing the socket would cost an operator their
        // session for typing quickly. Matches
        // bridge/routes/websockets_browser.py's dispatch_browser_event.
        if (mtype is not null)
        {
            var bucket = mtype == "input" ? budget.Input : budget.Control;
            if (!bucket.Allow())
            {
                _deps.Hub.Metric(
                    mtype == "input"
                        ? "ws_browser_rate_limited_total"
                        : "ws_browser_control_rate_limited_total",
                    1);
                _deps.Hub.Log("warning", $"ws_browser_rate_limited worker_id={workerId} type={mtype}");
                await conn.SendTextAsync(
                    ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?>
                    {
                        ["type"] = "error",
                        ["reason"] = "rate_limited",
                    }),
                    ct).ConfigureAwait(false);
                return;
            }
        }

        if (mtype is "input" or "hijack_request" or "hijack_release") _deps.Hub.State.TouchActivity(workerId);
        switch (mtype)
        {
            case "input" when message.GetValueOrDefault("data")?.ToString() is { Length: > 0 } typed:
                await DeckTurnAsync(workerId, conn, message, ct).ConfigureAwait(false);
                await HandleBrowserInputAsync(workerId, conn, typed, ct).ConfigureAwait(false);
                break;
            case "hijack_request":
                await RequestHijackAsync(workerId, conn, ct).ConfigureAwait(false);
                break;
            case "hijack_release":
                await ReleaseHijackAsync(workerId, conn, ct).ConfigureAwait(false);
                break;
            case "hijack_step":
                await StepAsync(workerId, conn, ct).ConfigureAwait(false);
                break;
            case "snapshot_req":
                // Another's request would disturb the holder of a lease, who waits for a prompt.
                if (_deps.Hub.Lease.TouchIfOwner(workerId, conn) is not null || !_deps.Hub.Lease.StillHijacked(workerId))
                {
                    await _deps.Hub.Presence.RequestSnapshotAsync(workerId, ct).ConfigureAwait(false);
                }

                break;
            case "heartbeat":
            {
                // Verify and touch the exact dashboard owner atomically.
                var exp = _deps.Hub.Lease.TouchIfOwner(workerId, conn);
                if (exp is not null)
                {
                    await conn.SendTextAsync(
                        ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?>
                        {
                            ["type"] = "heartbeat_ack",
                            ["lease_expires_at"] = _clock.Wall()
                                + (exp.Value - _clock.Monotonic()),
                            ["ts"] = _clock.Wall(),
                        }),
                        ct).ConfigureAwait(false);
                    await _deps.Hub.BroadcastHijackStateAsync(workerId, ct)
                        .ConfigureAwait(false);
                }

                break;
            }
            case "resume":
                await ResumeBrowserAsync(workerId, conn, message, ct).ConfigureAwait(false);
                break;
            case "presence_update":
            case "control_request":
            case "queued_input":
                // Whoever only watches is not among the people there, and so is not heard.
                await DeckTurnAsync(workerId, conn, message, ct).ConfigureAwait(false);
                if (mtype == "presence_update") await _deckMux.HandleMessageAsync(workerId, conn, message, ct).ConfigureAwait(false);
                break;
            case "fanout_send":
                await BrowserFanoutSendAsync(conn, message, ct).ConfigureAwait(false);
                break;
            case "ping":
                await conn.SendTextAsync(
                    ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?>
                    {
                        ["type"] = "pong",
                        ["ts"] = _clock.Wall(),
                    }),
                    ct).ConfigureAwait(false);
                break;
        }
    }

    /// <summary>Authorize and deliver what a browser typed.</summary>
    internal async Task<bool> SendBrowserInputAsync(
        string workerId,
        object browser,
        string text,
        CancellationToken cancellationToken = default) =>
        await _deps.Hub.Lease.SendBrowserInputAsync(workerId, browser, text, cancellationToken)
            .ConfigureAwait(false);

    /// <summary>
    /// How long finding out as what somebody may open a terminal may take, since a policy
    /// service may be asked (shorter in tests).
    /// </summary>
    internal TimeSpan RoleLimit { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>Answer a handshake with an HTTP status, so that no socket is opened.</summary>
    private static Task RefuseHandshakeAsync(HttpContext ctx, int status, string detail)
    {
        if (status == StatusCodes.Status401Unauthorized) ctx.Response.Headers.WWWAuthenticate = "Bearer";
        return DetailError(status, detail).ExecuteAsync(ctx);
    }

    private async Task HandleWorkerWs(HttpContext ctx, string workerId)
    {
        if (!ctx.WebSockets.IsWebSocketRequest)
        {
            ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
            return;
        }

        if (!SafeId.IsMatch(workerId))
        {
            ctx.Response.StatusCode = StatusCodes.Status422UnprocessableEntity;
            return;
        }

        if (!_deps.Hub.AdmitsWorker(WorkerBearerAuthentication.Presented(ctx.Request.Headers.Authorization)))
        {
            await RefuseHandshakeAsync(ctx, StatusCodes.Status401Unauthorized, "authentication required").ConfigureAwait(false);
            return;
        }

        var arrival = Hub.ConnectionManager.NextArrival();
        using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
        var conn = new BrowserWsConn(ws);
        // Seed the hub's state for a session it has not seen with that
        // session's own mode, before the registration creates it with the
        // unknown-worker default. A fresh WorkerTermState says "hijack" — the
        // reference's default too (bridge/models.py:147) — because an
        // unannounced worker is assumed to be arbitrated. But a *configured*
        // session already said what it is, and in the reference its runtime
        // announces exactly that on attach (worker_hello carries the
        // connector's input_mode). Without this, connecting a socket is enough
        // to turn a session the operator configured as `open` into one only a
        // lease holder may type at — an arbitration nobody asked for.
        var hadWorkerState = _deps.Hub.Registry.Contains(workerId);
        if (!await TakesWorkerAsync(workerId, conn, ws, arrival, ctx.RequestAborted).ConfigureAwait(false)) return;

        if (!hadWorkerState && _deps.Registry.TryGetDefinition(workerId, out var wdef))
        {
            _deps.Hub.Registry.Get(workerId)!.InputMode = wdef.InputMode;
        }
        // Online, and nothing else: a worker arriving is not a mode change.
        MarkWorker(workerId, isOnline: true);

        // Notify already-connected browsers (Python/Go worker_connected fan-out).
        await _deps.Hub.Conn.BroadcastToBrowsersAsync(
            workerId,
            new Dictionary<string, object?>
            {
                ["type"] = "worker_connected",
                ["worker_id"] = workerId,
                ["ts"] = _clock.Wall(),
            },
            CancellationToken.None).ConfigureAwait(false);

        var decoder = new ControlFrameDecoder(new DecoderOptions
        {
            MaxControlPayloadBytes = _deps.Hub.MaxWsMessageBytes,
            MaxBufferBytes = _deps.Hub.MaxWsMessageBytes,
        });
        try
        {
            await _deps.Hub.Presence.RequestSnapshotAsync(workerId, ctx.RequestAborted).ConfigureAwait(false);
            while (ws.State == WebSocketState.Open)
            {
                WebSocketMessage message;
                try
                {
                    message = await WebSocketMessageReader.ReadAsync(
                        ws,
                        _deps.Hub.MaxWsMessageBytes,
                        ctx.RequestAborted,
                        _workerFragmentObserved)
                        .ConfigureAwait(false);
                }
                catch (WebSocketMessageException ex)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(ws, ex.CloseStatus, ex.Message)
                        .ConfigureAwait(false);
                    break;
                }

                if (message.IsClose)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(
                            ws,
                            message.CloseStatus ?? WebSocketCloseStatus.NormalClosure,
                            message.CloseStatusDescription)
                        .ConfigureAwait(false);
                    break;
                }
                IReadOnlyList<Chunk> chunks;
                try
                {
                    chunks = decoder.FeedBytes(
                        message.Payload, preserveRawData: message.MessageType == WebSocketMessageType.Binary);
                }
                catch (ProtocolException ex)
                {
                    _deps.Hub.Log("warning", $"ws_worker_bad_stream worker_id={workerId}: {ex.Message} raw_len={message.Payload.Length}");
                    await conn.CloseOutputAsync(WebSocketCloseStatus.InvalidMessageType, ex.Message).ConfigureAwait(false);
                    break;
                }

                foreach (var chunk in chunks)
                {
                    if (!await ProcessWorkerChunkAsync(workerId, conn, chunk, ctx.RequestAborted)
                            .ConfigureAwait(false))
                    {
                        return;
                    }
                }
            }
        }
        finally
        {
            await _deps.Hub.Conn.ReconcileWorkerDisconnectAsync(workerId, conn)
                .ConfigureAwait(false);

            await CloseWorkerAsync(workerId, ws).ConfigureAwait(false);
        }
    }

    /// <summary>WebSocket adapter implementing <see cref="IWorkerWs"/>.</summary>
    internal class BrowserWsConn : IAbortableBrowserWs, IPolicySubject
    {
        private readonly WebSocket _ws;
        private readonly SemaphoreSlim _sendGate = new(1, 1);

        public BrowserWsConn(WebSocket ws, Principal? principal = null)
        {
            _ws = ws;
            Principal = principal ?? Principal.Anonymous();
        }

        /// <summary>
        /// Who opened this socket, judged again when viewer access is revoked. A
        /// worker socket (which reuses this adapter) carries the anonymous principal,
        /// which is never a share viewer.
        /// </summary>
        public Principal Principal { get; }

        /// <summary>Whom its resume tokens are given to.</summary>
        public string Holder { get; init; } = "";

        /// <summary>What a browser may do here; a resume can lower it.</summary>
        public string Role { get; set; } = "viewer";

        public string SubjectId => Principal.SubjectId;

        public string? TenantId => Principal.TenantId;

        public virtual bool IsTunnel => false;

        public bool OnlyWatches { get; init; }

        public IReadOnlyList<string> Roles => Principal.Roles.ToList();

        /// <summary>
        /// Send a close frame without waiting for the peer's: the receive loop owns
        /// the receive side and finishes the handshake. Under the send gate, since a
        /// close frame is a send. Never throws: a socket already going away has
        /// nothing left to tell.
        /// </summary>
        public virtual async Task CloseOutputAsync(WebSocketCloseStatus status, string reason)
        {
            if (!await _sendGate.WaitAsync(BrowserOutbox.LastWords).ConfigureAwait(false))
            {
                // A frame is on its way that the peer does not read, and a close would have
                // to wait behind it.
                _ws.Abort();
                return;
            }

            try
            {
                if (_ws.State == WebSocketState.Open)
                {
                    await _ws.CloseOutputAsync(status, reason, CancellationToken.None)
                        .ContinueWith(static t => _ = t.Exception, TaskScheduler.Default)
                        .ConfigureAwait(false);
                    // A peer that ignores the close never completes the handshake;
                    // abort it after the grace so its receive loop ends and it is
                    // unregistered.
                    var ws = _ws;
                    _ = Task.Delay(ViewerCloseGrace).ContinueWith(
                        _ => { if (ws.State != WebSocketState.Closed) ws.Abort(); },
                        TaskScheduler.Default);
                }
            }
            finally
            {
                _sendGate.Release();
            }
        }

        public bool IsActive => _ws.State == WebSocketState.Open;

        public void Abort() => _ws.Abort();

        public void Replaced() => _ = CloseOutputAsync(ReplacedCode, ReplacedReason);

        public virtual Task SendTextAsync(string payload, CancellationToken cancellationToken = default) =>
            SendAsync(Encoding.UTF8.GetBytes(payload), WebSocketMessageType.Text, cancellationToken);

        protected async Task SendAsync(byte[] message, WebSocketMessageType type, CancellationToken cancellationToken)
        {
            await _sendGate.WaitAsync(cancellationToken).ConfigureAwait(false);
            try
            {
                if (_ws.State != WebSocketState.Open)
                {
                    throw new WebSocketException("WebSocket is not open for send.");
                }
                await _ws.SendAsync(message, type, true, cancellationToken).ConfigureAwait(false);
            }
            finally
            {
                _sendGate.Release();
            }
        }
    }

    /// <summary>A tunnel's agent, which knows the tunnel's frames and nothing of the hub's.</summary>
    /// <remarks>
    /// What is typed goes to it on the terminal's own channel. A control message is of no
    /// use to it, and must not get there: it would be typed.
    /// </remarks>
    private sealed class TunnelAgentConn(WebSocket ws) : BrowserWsConn(ws)
    {
        public override bool IsTunnel => true;

        public override Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            var typed = string.Concat(new ControlFrameDecoder().Feed(payload).OfType<DataChunk>().Select(chunk => chunk.Data));
            return typed.Length == 0
                ? Task.CompletedTask
                : SendAsync(
                    TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, Encoding.UTF8.GetBytes(typed)),
                    WebSocketMessageType.Binary, cancellationToken);
        }
    }
}
