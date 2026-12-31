//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Loopback-only one-time login ticket endpoints and middleware wiring.
/// Parity with Python <c>provide.uterm.server.login_tickets</c>.
/// </summary>
public sealed partial class UtermServer
{
    private void UseLoginTicketMiddleware(WebApplication app)
    {
        app.UseMiddleware<LoopbackTicketMiddleware>(_loginTickets, _deps.Config);
    }

    private void MapLoginTicketRoutes(WebApplication app)
    {
        app.MapGet("/auth/ticket", (HttpContext ctx) =>
        {
            var ticket = ctx.Request.Query["ticket"].FirstOrDefault() ?? "";
            return CreateTicketExchangeResult(ctx, ticket, _loginTickets, _deps.Config);
        }).AllowAnonymous();

        app.MapPost("/auth/ticket", (Delegate)HandleMintLoginTicket);
    }

    internal static IResult CreateTicketExchangeResult(
        HttpContext ctx,
        string ticket,
        LoginTicketStore store,
        UtermServerConfig config)
    {
        if (!Provide.Uterm.Server.LoginTickets.IsLoopbackRequest(ctx))
        {
            return Results.Json(new { detail = "forbidden" }, JsonOpts, statusCode: StatusCodes.Status403Forbidden);
        }

        var token = store.Consume(ticket);
        if (token is null)
        {
            return Results.Json(
                new { detail = "invalid or expired ticket" },
                JsonOpts,
                statusCode: StatusCodes.Status401Unauthorized);
        }

        var prefix = UiPaths.MountPrefix(config.Ui.AppPath, "/app");
        var target = string.IsNullOrEmpty(prefix) ? "/" : prefix + "/";
        ctx.Response.Cookies.Append(
            config.Auth.TokenCookie,
            token,
            new CookieOptions
            {
                HttpOnly = true,
                SameSite = SameSiteMode.Strict,
                Path = "/",
                Secure = string.Equals(ctx.Request.Scheme, "https", StringComparison.OrdinalIgnoreCase),
            });
        ctx.Response.Headers.CacheControl = "no-store";
        ctx.Response.StatusCode = StatusCodes.Status303SeeOther;
        ctx.Response.Headers.Location = target;
        return Results.Empty;
    }

    private async Task<IResult> HandleMintLoginTicket(HttpContext ctx)
    {
        if (!Provide.Uterm.Server.LoginTickets.IsLoopbackRequest(ctx))
        {
            return DetailError(StatusCodes.Status403Forbidden, "forbidden");
        }

        var bearer = ExtractBearerTokenFromHttpContext(ctx);
        if (string.IsNullOrEmpty(bearer))
        {
            return DetailError(StatusCodes.Status401Unauthorized, "authentication required");
        }

        var principal = await Authenticate(ctx).ConfigureAwait(false);
        if (string.Equals(principal.SubjectId, "anonymous", StringComparison.Ordinal))
        {
            return DetailError(StatusCodes.Status401Unauthorized, "authentication required");
        }

        ctx.Response.Headers.CacheControl = "no-store";
        var ticket = _loginTickets.Issue(bearer);
        var prefix = UiPaths.MountPrefix(_deps.Config.Ui.AppPath, "/app");
        var loginPath = string.IsNullOrEmpty(prefix) ? $"/?ticket={ticket}" : $"{prefix}/?ticket={ticket}";
        return Results.Json(
            new { ticket, url = loginPath, expires_in = (int)_loginTickets.TtlS },
            JsonOpts);
    }

    private static string ExtractBearerTokenFromHttpContext(HttpContext ctx)
    {
        var authorization = ctx.Request.Headers.Authorization.ToString().Trim();
        if (authorization.Length == 0)
        {
            return "";
        }

        var parts = authorization.Split(' ', 2, StringSplitOptions.None);
        if (parts.Length != 2 || !parts[0].Equals("Bearer", StringComparison.OrdinalIgnoreCase))
        {
            return "";
        }

        return parts[1].Trim();
    }
}
