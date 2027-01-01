//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Session lifecycle + read control plane routes (Go routes_sessions_control.go).
/// </summary>
public sealed partial class UtermServer
{
    private void MapSessionControlRoutes(WebApplication app)
    {
        app.MapPost("/api/sessions/{sessionId}/connect", (Delegate)HandleConnectSession);
        app.MapPost("/api/sessions/{sessionId}/disconnect", (Delegate)HandleDisconnectSession);
        app.MapPost("/api/sessions/{sessionId}/restart", (Delegate)HandleRestartSession);
        app.MapPost("/api/sessions/{sessionId}/mode", (Delegate)HandleSessionMode);
        app.MapPost("/api/sessions/{sessionId}/clear", (Delegate)HandleClearSession);
        app.MapPost("/api/sessions/{sessionId}/analyze", (Delegate)HandleAnalyzeSession);
        app.MapGet("/api/sessions/{sessionId}/snapshot", (Delegate)HandleSessionSnapshot)
            .WithMetadata(new OpenDoor(Door.Reader)).AddEndpointFilter(WhileLetInAsync);
        app.MapGet("/api/sessions/{sessionId}/events", (Delegate)HandleSessionEvents);
    }

    private async Task<(Principal? P, SessionDefinition? Def, IResult? Error)> TryGatedSession(
        HttpContext ctx, string sessionId, string cap, bool atTerminal = false)
    {
        if (!SessionPathId(sessionId))
        {
            return (null, null, DetailError(422, "invalid session_id"));
        }

        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownSession(p, sessionId, out var def)) return (null, null, UnknownSession(sessionId));

        if (!(atTerminal ? _deps.Authz.CanDriveSession(p, def, cap) : _deps.Authz.CanMutateSession(p, def, cap)))
        {
            TellDenied(p, sessionId, 403, "mutate_denied");
            return (null, null, DetailError(403, "insufficient privileges"));
        }

        return (p, def, null);
    }

    /// <summary>Report a refusal, with the reference's word for why.</summary>
    private void TellDenied(Principal p, string sessionId, int status, string reason) => _deps.Hub.EmitTelemetry(
        "auth.denied", sessionId, principal: p.SubjectId, metadata: new() { ["status"] = status, ["reason"] = reason });

    private async Task<(Principal? P, IResult? Error)> TryReadableSession(HttpContext ctx, string sessionId, bool toAnalyze = false)
    {
        if (!SessionPathId(sessionId))
        {
            return (null, DetailError(422, "invalid session_id"));
        }

        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownSession(p, sessionId, out var def)) return (null, UnknownSession(sessionId));

        // To watch a session is not to put its program to work: neither a link nor its being public is enough for that.
        if (!_deps.Authz.CanReadSession(p, def, byLink: !toAnalyze) || (toAnalyze && !_deps.Authz.Belongs(p, def)))
        {
            TellDenied(p, sessionId, 403, "read_denied");
            return (null, DetailError(403, "insufficient privileges"));
        }

        LetIn(ctx, grounds => grounds with { OnlyWatches = !_deps.Authz.Reaches(p, def) });
        return (p, null);
    }

    private IResult StatusOrNotFound(string id, SessionStatus? st) =>
        st is null ? UnknownSession(id) : Results.Json(EnrichStatus(st), JsonOpts);

    private async Task<IResult> HandleConnectSession(HttpContext ctx, string sessionId)
    {
        var (_, def, err) = await TryGatedSession(ctx, sessionId, "session.control.connect").ConfigureAwait(false);
        if (err is not null) return err;
        // One that runs goes on; one that was stopped gets a new connector.
        var st = _deps.Registry.TryGetStatus(sessionId, out var now) && now.Connected
            ? now
            : await ActivateSessionAsync(sessionId, def!, ctx.RequestAborted).ConfigureAwait(false);
        return StatusOrNotFound(sessionId, st);
    }

    /// <summary>
    /// Stop the session. The connector goes with it and the worker leaves the
    /// hub — the reference's runtime stops its connector and its worker socket
    /// closes with it, and a session that kept a worker after being stopped
    /// could still be leased.
    /// </summary>
    private async Task<IResult> HandleDisconnectSession(HttpContext ctx, string sessionId)
    {
        var (_, def, err) = await TryGatedSession(ctx, sessionId, "session.control.connect").ConfigureAwait(false);
        if (err is not null) return err;
        if (def!.ConnectorType == "external")
            return StatusOrNotFound(sessionId, _deps.Registry.TryGetStatus(sessionId, out var external) ? external : null);
        await StopHostedAsync(sessionId).ConfigureAwait(false);
        return StatusOrNotFound(sessionId, _deps.Registry.StopSession(sessionId));
    }

    /// <summary>Stop, then start again — including the connector and its worker.</summary>
    private async Task<IResult> HandleRestartSession(HttpContext ctx, string sessionId)
    {
        var (_, def, err) = await TryGatedSession(ctx, sessionId, "session.control.connect").ConfigureAwait(false);
        if (err is not null) return err;
        await StopHostedAsync(sessionId).ConfigureAwait(false);
        return StatusOrNotFound(sessionId, await ActivateSessionAsync(sessionId, def!, ctx.RequestAborted).ConfigureAwait(false));
    }

    private async Task<IResult> HandleClearSession(HttpContext ctx, string sessionId)
    {
        var (_, _, err) = await TryGatedSession(ctx, sessionId, "session.control.clear").ConfigureAwait(false);
        if (err is not null) return err;
        if (_hosted.TryGetValue(sessionId, out var hosted)) await hosted.TellAsync(connector => connector.ClearScreen()).ConfigureAwait(false);
        return StatusOrNotFound(sessionId, _deps.Registry.ClearSession(sessionId));
    }

    private async Task<IResult> HandleSessionMode(HttpContext ctx, string sessionId)
    {
        var (_, _, err) = await TryGatedSession(ctx, sessionId, "session.control.mode", atTerminal: true).ConfigureAwait(false);
        if (err is not null) return err;
        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        var mode = Str(body, "input_mode");
        if (mode is not ("open" or "hijack"))
        {
            return DetailError(422, "input_mode must be 'open' or 'hijack'");
        }

        if (ExternalSession(sessionId)) mode = InputModes.Hijack;
        var st = await ChangeModeAsync(sessionId, mode, () => _deps.Registry.SetMode(sessionId, mode), ctx.RequestAborted)
            .ConfigureAwait(false);
        return StatusOrNotFound(sessionId, st);
    }

    /// <summary>
    /// Give a session another mode, by whichever route it was asked for.
    ///
    /// Opening a session ends the lease that was gating it, before the mode is written,
    /// for the hub does not open a session that is held. The worker's own route is
    /// refused there, while an operator is entitled to take the session back. But
    /// taking it back has to *end* the lease, because in open mode it no longer
    /// gates anyone's input: one left alive would go on telling its holder
    /// they have an exclusivity that everyone else now shares.
    /// </summary>
    private async Task<SessionStatus?> ChangeModeAsync(string sessionId, string mode, Func<SessionStatus?> change, CancellationToken ct)
    {
        if (mode == InputModes.Open)
        {
            await _deps.Hub.Conn.ForceReleaseHijackAsync(sessionId, ct).ConfigureAwait(false);
        }

        var st = change();
        if (st is null) return null;
        if (_hosted.TryGetValue(sessionId, out var hosted)) await hosted.TellAsync(connector => connector.SetMode(mode)).ConfigureAwait(false);
        await _deps.Hub.Router.SetInputModeAsync(sessionId, mode, ct).ConfigureAwait(false);
        return st;
    }

    /// <summary>
    /// What the connector makes of the session right now.
    ///
    /// The reference answers <c>{"session_id": ..., "analysis": &lt;string&gt;}</c>:
    /// <c>registry.analyze_session()</c> is typed <c>-&gt; str</c> and hands back
    /// <c>runtime.analyze()</c>, which is the connector's own prose — or the
    /// words "connector offline" when the session has no connector running.
    ///
    /// Answering session status here instead would be a different question
    /// under the same key: everything in a status object is already on
    /// <c>GET /api/sessions/{id}</c>, and none of it is an analysis.
    /// </summary>
    private async Task<IResult> HandleAnalyzeSession(HttpContext ctx, string sessionId)
    {
        var (_, err) = await TryReadableSession(ctx, sessionId, toAnalyze: true).ConfigureAwait(false);
        if (err is not null) return err;
        if (!_deps.Registry.TryGetStatus(sessionId, out _)) return UnknownSession(sessionId);

        var analysis = _hosted.TryGetValue(sessionId, out var hosted) ? hosted.Analysis() ?? ConnectorOffline : ConnectorOffline;
        return Results.Json(new { session_id = sessionId, analysis }, JsonOpts);
    }

    /// <summary>What the reference says when there is nothing to analyze.</summary>
    internal const string ConnectorOffline = "connector offline";

    /// <summary>A principal that reads what a session's terminal showed, for the output policy.</summary>
    private PolicyContext ReadsOutput(string sessionId, Principal p) => ContextOf(_deps.Hub, sessionId, p, "output");

    private static PolicyContext ContextOf(TermHub hub, string sessionId, Principal p, string action) =>
        PolicyContext.Of(sessionId, p.SubjectId, p.Roles.ToList(), action, p.TenantId, hub.TenantOf(sessionId));

    /// <summary>Whether <paramref name="p"/> has no part in the session, which is public.</summary>
    private bool OnlyWatches(string sessionId, Principal p) =>
        _deps.Registry.TryGetDefinition(sessionId, out var def) && !_deps.Authz.Reaches(p, def);

    /// <summary>
    /// The last screen, and how old it is. With <c>wait_ms</c> the worker is asked for a new
    /// one, for which that long is waited. The age and the source tell an idle terminal from
    /// a worker that is gone, whose last screen looks the same.
    /// </summary>
    private async Task<IResult> HandleSessionSnapshot(HttpContext ctx, string sessionId)
    {
        var (waitMs, badWait) = QueryWithin(ctx, "wait_ms", 0, 0, 10_000);
        if (badWait is not null) return badWait;
        var (p, err) = await TryReadableSession(ctx, sessionId).ConfigureAwait(false);
        if (err is not null) return err;
        var isFresh = false;
        if (waitMs > 0)
        {
            var before = _deps.Hub.Router.GetLastSnapshot(sessionId)?["event_seq"] as int? ?? 0;
            isFresh = await _deps.Hub.Polling.WaitForSnapshotAsync(sessionId, waitMs, before, ctx.RequestAborted)
                .ConfigureAwait(false) is not null;
        }

        var snap = await _deps.Hub.GetLastSnapshotForAsync(ReadsOutput(sessionId, p!), ctx.RequestAborted)
            .ConfigureAwait(false);
        // Results.Json sends an empty body for null, which no JSON client can read.
        if (snap is null) return Results.Text("null", "application/json");
        return Results.Json(
            new Dictionary<string, object?>(snap)
            {
                ["snapshot_age_ms"] = snap.GetValueOrDefault("ts") is double shown and > 0
                    ? (long)Math.Max(0, (_clock.Wall() - shown) * 1000)
                    : null,
                ["snapshot_source"] = isFresh ? "fresh" : "cache",
                ["snapshot_requested"] = waitMs > 0,
            },
            JsonOpts);
    }

    private async Task<IResult> HandleSessionEvents(HttpContext ctx, string sessionId)
    {
        var (limit, badLimit) = QueryWithin(ctx, "limit", 100, 1, 500);
        if (badLimit is not null) return badLimit;
        var (p, err) = await TryReadableSession(ctx, sessionId).ConfigureAwait(false);
        if (err is not null) return err;

        var events = await _deps.Hub.GetRecentEventsForAsync(
            ReadsOutput(sessionId, p!), limit, onlyWatches: OnlyWatches(sessionId, p!), cancellationToken: ctx.RequestAborted).ConfigureAwait(false);
        return Results.Json(events, JsonOpts);
    }
}
