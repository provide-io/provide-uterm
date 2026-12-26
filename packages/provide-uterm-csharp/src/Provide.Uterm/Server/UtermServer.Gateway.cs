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
/// The doors for people who log in through an SSH gateway. Port of <c>app/gateways.py</c> and
/// <c>routes/gateway.py</c>; a server without gateways does not have them.
/// </summary>
public sealed partial class UtermServer
{
    private static readonly object GatewayLoginKey = new();

    private readonly GatewayLogins? _gateways;

    /// <summary>The door of a gateway that a route is, in its metadata.</summary>
    private sealed record GatewayDoor(string Act);

    /// <summary>The people who come through the configured gateways (tests).</summary>
    internal GatewayLogins? Gateways => _gateways;

    /// <summary>
    /// Judge the pass that a request carries, before every other way in. Whatever else such a
    /// request brings counts for nothing; with a pass that is no good, or away from the doors,
    /// it is refused.
    /// </summary>
    private void JudgePasses(WebApplication app) => app.Use(async (ctx, next) =>
    {
        var authorization = ctx.Request.Headers.Authorization.OfType<string>().ToList();
        if (ctx.GetEndpoint() is not RouteEndpoint route || !AsksWhoIsThere(ctx, route) || !GatewayPass.IsCarriedBy(authorization))
        {
            await next(ctx).ConfigureAwait(false);
            return;
        }

        var visit = VisitOf(ctx) is { Door: Door.Terminal } terminal && ctx.WebSockets.IsWebSocketRequest ? terminal : null;
        try
        {
            var login = await _gateways!.AdmitAsync(new Knock(
                authorization,
                ctx.Request.Headers.ContainsKey("Cookie") || ctx.Request.Headers.ContainsKey("X-Api-Key"),
                visit is null ? route.Metadata.GetMetadata<GatewayDoor>()?.Act : GatewayPass.ActOpen,
                visit?.SessionId,
                ctx.Connection.RemoteIpAddress?.ToString() ?? "")).ConfigureAwait(false);
            ctx.Items[GatewayLoginKey] = login;
            if (login is not null)
            {
                var caller = new Grounds { Principal = login.Principal };
                ctx.Items[CallerKey] = caller;
                LetIn(ctx, _ => caller);
                if (visit is not null) _gateways.Opened(login, visit);
            }
        }
        catch (KnockRefusedException refused)
        {
            _deps.Hub.Log("info", $"gateway_login_refused status={refused.Status}");
            _deps.Metrics.Increment($"auth_failures_{(ctx.WebSockets.IsWebSocketRequest ? "ws" : "http")}_total", 1);
            await (ctx.WebSockets.IsWebSocketRequest
                ? RefuseHandshakeAsync(ctx, refused.Status, refused.Message)
                : DetailError(refused.Status, refused.Message).ExecuteAsync(ctx)).ConfigureAwait(false);
            return;
        }

        await next(ctx).ConfigureAwait(false);
    });

    /// <summary>Whether it matters at a route who is there, and a gateway may have brought them.</summary>
    private bool AsksWhoIsThere(HttpContext ctx, RouteEndpoint route) =>
        _gateways is not null
        && (route.Metadata.GetMetadata<IAllowAnonymous>() is null || route.Metadata.GetMetadata<GatewayDoor>() is not null || ctx.WebSockets.IsWebSocketRequest);

    /// <summary>Whether they came through a gateway, and not in an ordinary way.</summary>
    private static bool CameThroughGateway(HttpContext ctx) => ctx.Items.ContainsKey(GatewayLoginKey);

    private void MapGatewayRoutes(WebApplication app)
    {
        if (_gateways is null) return;

        // They open to a pass alone, which has been judged by the time a request comes here.
        app.MapPost("/api/gateway/key", (Delegate)HandleGatewayKey).AllowAnonymous().WithMetadata(new GatewayDoor(GatewayPass.ActKey));
        app.MapGet("/api/gateway/sessions", (Delegate)HandleGatewaySessions).AllowAnonymous().WithMetadata(new GatewayDoor(GatewayPass.ActSessions));
        MapSshKeyRoutes(app);
    }

    private static IResult NotAGateway() => DetailError(StatusCodes.Status401Unauthorized, "authentication required");

    /// <summary>Whether the key would open anything now.</summary>
    private static IResult HandleGatewayKey(HttpContext ctx) =>
        CameThroughGateway(ctx) ? Results.Json(new { known = ctx.Items[GatewayLoginKey] is not null }) : NotAGateway();

    /// <summary>Who the person is, and the sessions they may open.</summary>
    private IResult HandleGatewaySessions(HttpContext ctx)
    {
        if (ctx.Items[GatewayLoginKey] is not GatewayLogin login) return NotAGateway();
        var sessions = _deps.Registry.ListWithDefinitions().Select(item => item.Definition!)
            .Where(session => _deps.Authz.CanReadSession(login.Principal, session))
            .OrderBy(session => session.SessionId, CtrlMsg.CanonicalJson.CodePointOrder)
            .Select(session => new { session_id = session.SessionId, display_name = session.DisplayName });
        return Results.Json(new { subject = login.Principal.SubjectId, role = login.Role, sessions });
    }

    /// <summary>
    /// Let the SSH keys of whoever has just signed in follow them. An API key is no sign-in,
    /// whatever name an identity provider gives its holder.
    /// </summary>
    private async Task FollowSignInAsync(HttpContext ctx, Principal principal)
    {
        if (_gateways is null || ctx.Request.Headers.ContainsKey("X-Api-Key")) return;
        try
        {
            await _gateways.Keys.SignedInAsync(principal).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            // Their request goes on. The next one tries again.
            _deps.Hub.Log("error", $"ssh_keys_sign_in_failed error={error.Message}");
        }
    }

    private static async Task KeepLookingAsync(GatewayLogins logins, CancellationToken ct)
    {
        var pause = GatewayLogins.RecheckEvery;
        while (true)
        {
            await Task.Delay(pause, ct).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            if (ct.IsCancellationRequested) return;
            pause = await logins.LookAsync().ConfigureAwait(false);
        }
    }
}
