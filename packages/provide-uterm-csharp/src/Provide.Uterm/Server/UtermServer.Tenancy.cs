//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Sessions belong to a tenant: whoever is of another is told of a session what he would
/// be told of one that is not there, but for a public one, which he may watch.
/// </summary>
public sealed partial class UtermServer
{
    private static IResult UnknownSession(string sessionId) => DetailError(404, "unknown session: " + sessionId);

    /// <summary>Whether there is a session of that id for <paramref name="p"/>.</summary>
    private bool TryKnownSession(Principal p, string sessionId, out SessionDefinition def) =>
        _deps.Registry.TryGetDefinition(sessionId, out def) && _deps.Authz.CanKnowOf(p, def);

    /// <summary>The tenant of a session; null when it has none or is gone.</summary>
    private string? TenantOf(string sessionId) =>
        _deps.Registry.TryGetDefinition(sessionId, out var def) ? def.TenantId : null;

    /// <summary>Whose something is, the server says, by who makes it.</summary>
    private static IResult? TenantRefusal(Dictionary<string, JsonElement> body) =>
        body.ContainsKey("tenant_id") ? DetailError(422, "tenant_id is server-assigned and cannot be supplied") : null;

    /// <summary>A session as <paramref name="p"/> is told of it: whoever only watches it is not told whose it is.</summary>
    private SessionStatus RecordFor(Principal p, SessionDefinition def, SessionStatus status)
    {
        var record = EnrichStatus(status);
        if (_deps.Authz.Reaches(p, def)) return record;
        record = record.Clone();
        (record.Owner, record.TenantId) = (null, null);
        return record;
    }

    /// <summary>
    /// Whether the command waits for <paramref name="admin"/>: the sessions it is for are of
    /// his tenant. One that is gone counts for nothing, and when none is left only an admin
    /// of the whole server decides.
    /// </summary>
    private bool IsForAdmin(Principal admin, ApprovalRequest request)
    {
        var sessions = (request.IsFanout ? request.WorkerIds : [request.WorkerId])
            .Select(id => _deps.Registry.TryGetDefinition(id, out var def) ? def : null)
            .OfType<SessionDefinition>()
            .ToList();
        return sessions.Count > 0 ? sessions.TrueForAll(def => _deps.Authz.Belongs(admin, def)) : admin.TenantId is null;
    }

    /// <summary>Whether it was <paramref name="p"/> who typed the command, who may not decide about it himself.</summary>
    private static bool IsSubmitter(Principal p, ApprovalRequest request) =>
        p.Identity == Principal.IdentityIn(request.SubmitterTenantId, request.SubmitterId);

    /// <summary>Whether the approval routes would let whoever opened this browser decide. An admin of the one session, by a share link say, may not.</summary>
    private bool DecidesApproval(object browser, string role, ApprovalRequest request) =>
        role == "admin" && browser is BrowserWsConn { Principal: var who } && _deps.Authz.IsAdmin(who) && IsForAdmin(who, request);
}
