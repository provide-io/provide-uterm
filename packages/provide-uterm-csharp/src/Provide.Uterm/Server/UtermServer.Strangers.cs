//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>
/// The gate in front of every route: somebody who does not say who they are is asked,
/// with a 401, before anything is looked up. Python's <c>_require_authenticated</c>,
/// which it hangs on every router.
/// </summary>
/// <remarks>
/// It is one gate and no line in each handler, because a handler that forgets the line
/// looks like any other and serves whatever a session that is "public" lets anybody
/// read. A route that has to answer a stranger says so where it is mapped, with
/// <c>AllowAnonymous</c>; a socket that does has a gate of its own.
/// </remarks>
public sealed partial class UtermServer
{
    private static readonly object CallerKey = new();

    private static bool IsStranger(Principal p) => p.SubjectId == "anonymous";

    /// <summary>Every route that is served (tests).</summary>
    internal IReadOnlyList<Endpoint> Endpoints =>
        [.. ((IEndpointRouteBuilder)_app!).DataSources.SelectMany(source => source.Endpoints)];

    private void RefuseStrangers(WebApplication app) => app.Use(async (ctx, next) =>
    {
        // What is no route, or not with this method, is answered as such.
        if (ctx.GetEndpoint() is RouteEndpoint route
            && route.Metadata.GetMetadata<IAllowAnonymous>() is null
            && IsStranger(await Authenticate(ctx).ConfigureAwait(false)))
        {
            await DetailError(StatusCodes.Status401Unauthorized, "authentication required").ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        await next(ctx).ConfigureAwait(false);
    });

    /// <summary>Who is calling. Asked for once in a request, however many times it is needed.</summary>
    private async Task<Principal> Authenticate(HttpContext ctx)
    {
        if (ctx.Items[CallerKey] is not Grounds caller)
        {
            var principal = await IdentifyAsync(ctx).ConfigureAwait(false);
            caller = TunnelLink(ctx) is { Link: var link, Token: var token }
                ? new Grounds { Principal = principal.With(link), LinkToken = token }
                : new Grounds { Principal = principal };
            ctx.Items[CallerKey] = caller;
            LetIn(ctx, _ => caller);
            if (VisitOf(ctx) is { Door: Door.Reader } waiting) _visits.LookAgainInTime(waiting);
        }

        return caller.Principal!;
    }

    /// <summary>What whoever has made this request came with. He has been <see cref="Authenticate">asked</see> before.</summary>
    private static Grounds GroundsOf(HttpContext ctx) => (Grounds)ctx.Items[CallerKey]!;

    private async Task<Principal> IdentifyAsync(HttpContext ctx)
    {
        var req = new AuthRequest
        {
            SourceIp = ctx.Connection.RemoteIpAddress?.ToString() ?? "",
        };
        foreach (var h in ctx.Request.Headers)
        {
            req.Headers[h.Key] = h.Value.ToString();
        }

        foreach (var c in ctx.Request.Cookies)
        {
            req.Cookies[c.Key] = c.Value;
        }

        var principal = await _deps.Auth.AuthenticateAsync(req, ctx.RequestAborted).ConfigureAwait(false);
        await FollowSignInAsync(ctx, principal).ConfigureAwait(false);
        return principal;
    }
}
