//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.FileProviders;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// The HTML pages below the app path and the frontend's files below the assets
/// path. Port of <c>routes/pages.py</c> and <c>mount_frontend_assets</c>.
/// </summary>
public sealed partial class UtermServer
{
    private UiPages _pages = new(null);

    private void MapStaticUi(WebApplication app)
    {
        var frontendDir = _deps.FrontendDir
            ?? Environment.GetEnvironmentVariable("UTERM_FRONTEND_DIR");
        if (!string.IsNullOrWhiteSpace(frontendDir) && Directory.Exists(frontendDir))
        {
            _pages = new UiPages(frontendDir);
            // Public, as in the reference: a page needs them before it knows who reads it.
            app.UseStaticFiles(new StaticFileOptions
            {
                FileProvider = new PhysicalFileProvider(Path.GetFullPath(frontendDir)),
                RequestPath = UiPaths.MountPrefix(_deps.Config.Ui.AssetsPath, "/ui"),
            });
        }

        var pages = UiPaths.MountPrefix(_deps.Config.Ui.AppPath, "/app");
        // Cast, or a handler of the context alone counts as one that writes its own answer.
        app.MapGet(pages + "/", (Delegate)((HttpContext ctx) => ServerPage(ctx, "dashboard")));
        app.MapGet(pages + "/connect", (Delegate)((HttpContext ctx) => ServerPage(ctx, "connect")));
        foreach (var kind in new[] { "session", "operator", "replay" })
        {
            app.MapGet($"{pages}/{kind}/{{sessionId}}", (HttpContext ctx, string sessionId) => SessionPage(ctx, kind, sessionId));
        }
    }

    /// <summary>A page about the server as a whole.</summary>
    private async Task<IResult> ServerPage(HttpContext ctx, string kind)
    {
        var (p, refusal) = await RequireAuthenticated(ctx).ConfigureAwait(false);
        if (refusal is not null) return refusal;
        SetPageCookies(ctx, p, "operator");
        return Html(_pages.Page(_deps.Config.Ui, kind, _deps.Config.Server.Title));
    }

    /// <summary>A page about one session, for whoever may read it.</summary>
    private async Task<IResult> SessionPage(HttpContext ctx, string kind, string sessionId)
    {
        var (p, refusal) = await RequireAuthenticated(ctx).ConfigureAwait(false);
        if (refusal is not null) return refusal;
        if (!SafeId.IsMatch(sessionId)) return DetailError(422, "invalid session_id");
        if (!_deps.Registry.TryGetDefinition(sessionId, out var def))
        {
            return DetailError(404, "unknown session: " + sessionId);
        }

        if (!_deps.Authz.CanReadSession(p, def)) return DetailError(403, "insufficient privileges");
        var surface = kind == "session" ? "user" : "operator";
        SetPageCookies(ctx, p, surface);
        return Html(_pages.Page(_deps.Config.Ui, kind, def.DisplayName, new PageSession(sessionId, surface, ShareRole(p))));
    }

    private static IResult Html(string page) => Results.Content(page, "text/html; charset=utf-8");

    /// <summary>The role of a share link's viewer, the last part of a <c>share:{session}:{role}</c> subject; else null.</summary>
    private static string? ShareRole(Principal p) =>
        p.SubjectId.StartsWith("share:", StringComparison.Ordinal) ? p.SubjectId.Split(':')[^1] : null;

    /// <summary>
    /// Leaves with the browser who it is, for the WebSocket its page opens next:
    /// a script cannot give one the headers this request came with. Port of
    /// <c>_set_page_cookies</c>.
    /// </summary>
    private void SetPageCookies(HttpContext ctx, Principal p, string surface)
    {
        var auth = _deps.Config.Auth;
        var options = new CookieOptions
        {
            Path = "/",
            HttpOnly = true,
            SameSite = SameSiteMode.Lax,
            // A reverse proxy says so when it is the one that speaks TLS.
            Secure = ctx.Request.IsHttps
                || ctx.Request.Headers["X-Forwarded-Proto"].ToString().Contains("https", StringComparison.OrdinalIgnoreCase),
        };
        ctx.Response.Cookies.Append(auth.PrincipalCookie, p.Name, options);
        ctx.Response.Cookies.Append(auth.SurfaceCookie, surface, options);
        var token = auth.Mode == "jwt"
            ? LocalIdentityProvider.ExtractBearerToken(new AuthRequest
            {
                Headers = { ["authorization"] = ctx.Request.Headers.Authorization.ToString() },
            })
            : "";
        if (token.Length > 0)
        {
            ctx.Response.Cookies.Append(auth.TokenCookie, token, options);
        }
    }
}
