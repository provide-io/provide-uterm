//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using System.Text.Unicode;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>
/// POST /api/sessions/{sessionId}/viewers/revoke (Python routes/viewers.py, Go
/// routes_viewers.go): record a share-viewer cutoff for the session, or for one
/// share subject of it when the body names one, and end whatever a share viewer
/// has open that it now refuses.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>How many browsers the hub holds for a session (tests).</summary>
    internal int HubBrowserCount(string sessionId) => _deps.Hub.Conn.BrowsersOf(sessionId).Count;

    private void MapViewerRoutes(WebApplication app) =>
        app.MapPost("/api/sessions/{sessionId}/viewers/revoke", (Delegate)HandleRevokeViewers);

    /// <summary>
    /// The share subject a revoke body names, or <c>null</c> to revoke every share
    /// viewer; or the refusal to answer with. No body, a blank one, <c>null</c> and
    /// <c>{}</c> all mean the whole session, as before the body existed (<c>null</c>
    /// is "no body" across the ports, as in the reference's optional bodies).
    /// Anything else must be exactly <c>{"subject": "&lt;string&gt;"}</c>: an
    /// unknown key (a misspelt <c>subject</c>) or a null subject is refused rather
    /// than read as "every viewer", which would close sockets the caller meant to
    /// leave open. A byte-order mark is refused, as in the other ports.
    /// </summary>
    private static async Task<(string? Subject, IResult? Error)> RequestedSubject(HttpContext ctx, string sessionId)
    {
        var invalid = (default(string), DetailError(422, "invalid request body"));
        // Read up to one byte past the cap and no further: the largest body worth
        // reading is a 512-byte subject in its envelope.
        var buffer = new byte[AuthorizationService.ShareViewerRevokeBodyMaxBytes + 1];
        var size = 0;
        int read;
        while (size < buffer.Length
            && (read = await ctx.Request.Body.ReadAsync(buffer.AsMemory(size), ctx.RequestAborted).ConfigureAwait(false)) > 0)
        {
            size += read;
        }
        if (size > AuthorizationService.ShareViewerRevokeBodyMaxBytes) return invalid;
        // JSON's own whitespace only (RFC 8259), as every port trims.
        var raw = buffer.AsSpan(0, size).Trim(" \t\r\n"u8);
        if (raw.IsEmpty) return (null, null);
        if (!IsSentAsJson(ctx)) return invalid;
        if (!Utf8.IsValid(raw)) return (null, NoText());
        if (raw.StartsWith(Encoding.UTF8.Preamble)) return invalid;
        JsonElement? named = null;
        try
        {
            using var doc = JsonDocument.Parse(raw.ToArray());
            if (doc.RootElement.ValueKind == JsonValueKind.Null) return (null, null);
            if (doc.RootElement.ValueKind != JsonValueKind.Object) return invalid;
            foreach (var field in doc.RootElement.EnumerateObject())
            {
                if (field.Name != "subject") return invalid;
                // The last of a repeated key wins, as in the other ports' parsers.
                named = field.Value.Clone();
            }
        }
        catch (JsonException)
        {
            return invalid;
        }
        if (named is not { } value) return (null, null);
        if (value.ValueKind != JsonValueKind.String) return invalid;
        string subject;
        try
        {
            subject = value.GetString()!;
        }
        catch (InvalidOperationException)
        {
            // JSON can spell a lone surrogate, which is not text and which
            // System.Text.Json will not decode: malformed, as in the other ports.
            return invalid;
        }
        return AuthorizationService.IsShareSubjectOf(subject, sessionId)
            ? (subject, null)
            : (null, DetailError(422, "subject must be a share subject of this session"));
    }

    private async Task<IResult> HandleRevokeViewers(HttpContext ctx, string sessionId)
    {
        var (p, def, err) = await TryGatedSession(ctx, sessionId, "session.control.update").ConfigureAwait(false);
        if (err is not null) return err;
        var (subject, refused) = await RequestedSubject(ctx, sessionId).ConfigureAwait(false);
        if (refused is not null) return refused;
        // The cutoffs of sessions that are gone would fill the table.
        foreach (var gone in _deps.Authz.ShareViewerRevokedSessions().Where(id => !_deps.Registry.TryGetDefinition(id, out _)))
        {
            _deps.Authz.ForgetShareViewers(gone);
        }

        double revokedAt;
        if (subject is not null)
        {
            try
            {
                revokedAt = _deps.Authz.RevokeShareViewerSubject(sessionId, subject, _clock.Wall());
            }
            catch (ShareViewerSubjectRevocationsFullException)
            {
                return DetailError(429, "too many viewers of this session revoked one by one; revoke them all instead");
            }
            catch (ShareViewerRevocationsFullException)
            {
                return DetailError(429, "too many viewers revoked one by one; try again later");
            }
        }
        else if (RevokeSession(ctx, p!, sessionId) is { } cutoff)
        {
            revokedAt = cutoff;
        }
        else
        {
            return DetailError(429, "too many sessions with revoked viewers; try again later");
        }

        // By principal alone: a provider can resolve a share viewer to a role
        // other than viewer, and what is revoked is the token, not the role. The
        // predicate is the same either way: a subject cutoff ends what that
        // subject has open and nobody else's.
        var closed = _visits.ViewersRevoked(sessionId);
        var detail = new Dictionary<string, object?> { ["closed"] = closed, ["revoked_at"] = revokedAt };
        if (subject is not null) detail["subject"] = subject;
        Audit(ctx, "session.viewers.revoke", p!, sessionId, def!.TenantId, detail);
        var answer = new Dictionary<string, object?>
        {
            ["session_id"] = sessionId,
            ["revoked_at"] = revokedAt,
            ["closed"] = closed,
            ["close_code"] = End.Link.Code,
            ["close_reason"] = End.Link.Reason,
        };
        // The subject that was applied, so a caller can see its body was honoured.
        // Absent for a whole-session revoke, whose answer keeps its original shape.
        if (subject is not null) answer["subject"] = subject;
        return Results.Json(answer, JsonOpts);
    }

    /// <summary>
    /// Record the cutoff for every share viewer of the session and return it, or
    /// <c>null</c> when the cutoff table is full.
    /// </summary>
    private double? RevokeSession(HttpContext ctx, Principal p, string sessionId)
    {
        // The embedder's service token is an admin of the whole server and revokes for
        // everyone, so only other callers are held to a share of their own.
        var revoker = _deps.Authz.IsSystemAdmin(p) ? null : p.Identity;
        try
        {
            // The cap made room by dropping this principal's oldest cutoff, so
            // that session's earlier share tokens are admitted again: say so.
            return _deps.Authz.RevokeShareViewers(sessionId, _clock.Wall(), revoker, evicted =>
                Audit(ctx, "session.viewers.cutoff_evicted", p, evicted, TenantOf(evicted), new() { ["revoked_session_id"] = sessionId }));
        }
        catch (ShareViewerRevocationsFullException)
        {
            return null;
        }
    }
}
