//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>What a request did, for the audit trail.</summary>
public sealed partial class UtermServer
{
    /// <summary>How much of a fanned-out command its audit record shows.</summary>
    private const int AuditedCommandChars = 120;

    /// <param name="ctx">The request.</param>
    /// <param name="action">What it did, dot-delimited.</param>
    /// <param name="principal">Who made it.</param>
    /// <param name="sessionId">The session it was done to, if any.</param>
    /// <param name="sessionTenantId">That session's tenant, if it has one.</param>
    /// <param name="detail">What else there is to say.</param>
    private void Audit(
        HttpContext ctx,
        string action,
        Principal principal,
        string sessionId = "",
        string? sessionTenantId = null,
        Dictionary<string, object?>? detail = null) => _deps.Audit.Record(
            action,
            principal.SubjectId,
            sessionId,
            ctx.Connection.RemoteIpAddress?.ToString() ?? "",
            detail,
            principal.TenantId,
            sessionTenantId);

    /// <summary>
    /// A command as an audit record shows it. Hidden first and cut then: a cut could
    /// leave part of a secret that no rule knows.
    /// </summary>
    private static string AuditedCommand(string command) =>
        Hub.CodePoints.First(GovernanceAnswers.Redactor.Redact(command), AuditedCommandChars);
}
