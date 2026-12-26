//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;

namespace Provide.Uterm.Server;

/// <summary>The list of the sessions somebody may read.</summary>
public sealed partial class UtermServer
{
    private async Task<IResult> HandleListSessions(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var (q, badQuery) = QueryText(ctx, "q", max: 200);
        var (limit, badLimit) = QueryWithin(ctx, "limit", 50, 1, 200);
        var (offset, badOffset) = QueryWithin(ctx, "offset", 0, 0);
        if ((badQuery ?? badLimit ?? badOffset) is { } refusal) return refusal;
        string Asked(string key) => QueryText(ctx, key).Value ?? "";

        var items = _deps.Registry.ListWithDefinitions()
            .Where(it => it.Definition is not null && it.Status is not null && _deps.Authz.CanReadSession(p, it.Definition))
            .Select(it => RecordFor(p, it.Definition!, it.Status!));
        if (ctx.Request.Query.TryGetValue("tag", out var tags)) items = items.Where(it => it.Tags.Any(tag => tags.Contains(tag)));
        if (Asked("connector_type") is { Length: > 0 } type) items = items.Where(it => it.ConnectorType == type);
        if (Asked("visibility") is { Length: > 0 } visibility) items = items.Where(it => it.Visibility == visibility);
        if (Asked("state") is { Length: > 0 } state) items = items.Where(it => it.LifecycleState == state);
        if (!string.IsNullOrEmpty(q))
        {
            var part = q.ToLowerInvariant();
            items = items.Where(it =>
                it.Tags.Concat([it.SessionId, it.DisplayName]).Any(text => text.ToLowerInvariant().Contains(part, StringComparison.Ordinal)));
        }

        Func<SessionStatus, string> key = Asked("sort") switch
        {
            "display_name" => it => it.DisplayName,
            "session_id" => it => it.SessionId,
            _ => it => it.CreatedAt,
        };
        var sorted = Asked("order") == "asc" ? items.OrderBy(key, StringComparer.Ordinal) : items.OrderByDescending(key, StringComparer.Ordinal);
        return Results.Json(sorted.Skip(offset).Take(limit).ToList(), JsonOpts);
    }
}
