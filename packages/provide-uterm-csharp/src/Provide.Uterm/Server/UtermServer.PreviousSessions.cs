//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Provide.Uterm.CaptureState;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// The captured sessions that have ended: who may read them, and who may say whose they
/// are. Port of <c>routes/previous_sessions</c>. Fewer people read such a session than the
/// running one: its owner, an admin, and an operator unless it was private. Never a share
/// viewer, for a link is for the running session.
/// </summary>
public sealed partial class UtermServer
{
    private CaptureStateStore? _captureState;

    private void StartCaptureState()
    {
        _captureState = CaptureStateStore.For(_deps.Config.SessionPersistence, _deps.Hub.Log);
        _captureState?.Load();
    }

    private void MapPreviousSessionRoutes(WebApplication app)
    {
        app.MapGet("/api/previous-sessions", (Delegate)HandleListPreviousSessions);
        app.MapGet("/api/previous-sessions/{sessionId}", (Delegate)HandleGetPreviousSession);
        app.MapPatch("/api/previous-sessions/{sessionId}", (Delegate)HandlePatchPreviousSession);
    }

    /// <summary>Whether <paramref name="p"/> is an admin who may take over any session he reaches.</summary>
    private bool IsAdminOverSessions(Principal p) => _deps.Authz.IsAdmin(p) && _deps.Authz.HasCapability(p, "session.control.hijack");

    private bool MayReadPrevious(Principal p, SessionDefinition session)
    {
        // That it was public is for those who watched it then; now it is its tenant's.
        if (IsShareViewer(p) || !_deps.Authz.Belongs(p, session) || !_deps.Authz.CanReadSession(p, session, byLink: false)) return false;
        return _deps.Authz.IsOwner(p, session)
            || IsAdminOverSessions(p)
            || (p.Roles.Has("admin") && p.AdminSessionScope == session.SessionId && _deps.Authz.HasCapability(p, "session.control.hijack"))
            || (session.Visibility != "private" && _deps.Authz.HasRole(p, "operator"));
    }

    private static bool IsShareViewer(Principal p) => p.SubjectId.StartsWith("share:", StringComparison.Ordinal);

    private async Task<IResult> HandleListPreviousSessions(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var kept = _captureState?.List() ?? [];
        return Results.Json(new { sessions = kept.Where(record => MayReadPrevious(p, record.Definition)).Select(record => record.Summary()) });
    }

    private static IResult NoPreviousSession(string sessionId) => DetailError(404, $"unknown previous session: {sessionId}");

    /// <summary>The session that a request names, as the list has it, or the refusal.</summary>
    private (CaptureRecord? Kept, IResult? Refusal) PreviousSession(Principal p, string sessionId)
    {
        if (!IsSessionId(sessionId)) return (null, DetailError(422, "invalid route path parameters"));
        return _captureState?.Find(sessionId) is { } kept && _deps.Authz.Belongs(p, kept.Definition)
            ? (kept, null)
            : (null, NoPreviousSession(sessionId));
    }

    private async Task<IResult> HandleGetPreviousSession(HttpContext ctx, string sessionId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var (kept, refusal) = PreviousSession(p, sessionId);
        if (kept is null) return refusal!;
        // Decided before the file with the screen is read.
        if (!MayReadPrevious(p, kept.Definition)) return DetailError(403, "insufficient privileges");
        if (await _captureState!.ReadAsync(sessionId).ConfigureAwait(false) is not { } record) return NoPreviousSession(sessionId);
        Redaction.StreamRedactor? redactor;
        try
        {
            redactor = await _deps.Hub.RedactorForAsync(ReadsOutput(sessionId, p), ctx.RequestAborted).ConfigureAwait(false);
        }
        catch (Exception unanswered) when (!ctx.RequestAborted.IsCancellationRequested)
        {
            // What must be hidden is not known, so nothing is shown.
            _deps.Hub.Log("error", $"output_policy_unavailable session_id={sessionId} error={unanswered.Message}");
            return DetailError(503, "output policy unavailable");
        }

        string Shown(string text) => redactor?.Redact(text) ?? text;
        var answer = record.Summary();
        answer["screen"] = Shown(record.Screen ?? "");
        answer["scrollback"] = record.Scrollback.Select(Shown).ToList();
        return Results.Json(answer);
    }

    /// <summary>
    /// Say whose an ended session is, and who else may read it. PAM's sessions begin
    /// without an owner, and one that ends before it gets one could be read by admins alone.
    /// The body is judged last, so nobody learns from it that there is such a session.
    /// </summary>
    private async Task<IResult> HandlePatchPreviousSession(HttpContext ctx, string sessionId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var (kept, refusal) = PreviousSession(p, sessionId);
        if (kept is null) return refusal!;
        // Whoever could not read the session does not make himself its owner to read it then.
        if (IsShareViewer(p) || !IsAdminOverSessions(p) || !_deps.Authz.CanMutateSession(p, kept.Definition, "session.control.update"))
        {
            return DetailError(403, "admin privileges required");
        }

        var (body, unreadable) = await ReadBody(ctx, otherwise: () => DetailError(422, "invalid request body")).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (body.Count == 0 || body.Keys.Any(key => key is not ("owner" or "visibility")))
        {
            return DetailError(422, "a previous session takes owner and/or visibility, nothing else");
        }

        // One without an owner counts for its user, which is how it began.
        if (body.TryGetValue("owner", out var owner) && owner.ValueKind != System.Text.Json.JsonValueKind.String)
        {
            return DetailError(422, "owner must be a string");
        }

        var changes = new List<Action<SessionDefinition>>();
        if (FirstProblem(sessionId, body, changes) is { } problem) return DetailError(422, problem);
        CaptureRecord? changed;
        try
        {
            changed = await _captureState!.UpdateAsync(sessionId, session => changes.ForEach(change => change(session))).ConfigureAwait(false);
        }
        catch (RecordException)
        {
            // The store has logged why.
            return DetailError(500, "previous session not saved");
        }

        if (changed is null) return NoPreviousSession(sessionId);
        Audit(ctx, "previous_session.update", p, sessionId, kept.Definition.TenantId, body.ToDictionary(field => field.Key, field => ConfigValue(field.Value)));
        return Results.Json(changed.Summary());
    }
}
