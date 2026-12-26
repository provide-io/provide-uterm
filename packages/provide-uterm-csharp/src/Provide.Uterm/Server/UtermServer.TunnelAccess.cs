//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Server;

/// <summary>
/// Whom the tokens of a tunnel let in: the holder of a link's cookie to the session of
/// that link, and the tunnel's own client to its worker socket. Port of Python's
/// <c>app/factory_tunnel_auth.py</c>.
/// </summary>
public sealed partial class UtermServer
{
    /// <summary>
    /// What of the REST surface and the sockets belongs to one session. A link's cookie
    /// is asked for nowhere else, so what it grants cannot reach another session.
    /// </summary>
    [GeneratedRegex(@"\A/(?:api/sessions/(?<id>[\w-]+)(?:/.*)?|ws/browser/(?<id>[\w-]+)/term|worker/(?<id>[\w-]+)/hijack(?:/.*)?)\z", RegexOptions.Singleline)]
    private static partial Regex SessionSurface();

    [GeneratedRegex(@"\A/(?:session|operator|replay|inspect)/(?<id>[\w-]+)\z")]
    private static partial Regex SessionPages();

    private static string TunnelCookie(string sessionId) => "uterm_tunnel_" + sessionId;

    /// <summary>
    /// Drop what opens <paramref name="sessionId"/> without an account. A session that
    /// ends takes it along, and one that begins starts without: it would open a later
    /// session of the same name. The cutoffs of its share viewers stay for that reason.
    /// </summary>
    private void DropTunnelTokens(string sessionId)
    {
        var store = EnsureTunnelStore();
        store.DeleteToken(sessionId);
        store.DiscardInvitesForSession(sessionId);
    }

    /// <summary>
    /// The tokens of <paramref name="sessionId"/>, if this caller may still use them:
    /// they have expired neither, nor were they given to another address.
    /// </summary>
    private TokenRecord? LiveTunnelTokens(HttpContext ctx, string sessionId) =>
        EnsureTunnelStore().GetToken(sessionId) is { } tokens
        && _clock.Wall() <= tokens.ExpiresAt
        && !(_deps.Config.Tunnel.IpBinding
            && !string.IsNullOrEmpty(tokens.IssuedIp)
            && tokens.IssuedIp != ctx.Connection.RemoteIpAddress?.ToString())
            ? tokens
            : null;

    /// <summary>The session whose share cookie is good for <paramref name="path"/>, or null.</summary>
    internal static string? ShareSession(string path, string? appPath)
    {
        var found = SessionSurface().Match(path);
        var pages = UiPaths.MountPrefix(appPath, "/app");
        if (!found.Success && path.StartsWith(pages, StringComparison.Ordinal))
        {
            found = SessionPages().Match(path[pages.Length..]);
        }

        return found.Success ? found.Groups["id"].Value : null;
    }

    /// <summary>Whom the cookie of a tunnel's link makes of the caller at the terminal, or null.</summary>
    private (Principal Link, string Token)? TunnelLink(HttpContext ctx)
    {
        if (ShareSession(ctx.Request.Path.Value!, _deps.Config.Ui.AppPath) is not { } id
            || ctx.Request.Cookies[TunnelCookie(id)] is not { Length: > 0 } token
            || LiveTunnelTokens(ctx, id) is not { } tokens)
        {
            return null;
        }

        if (TunnelTokens.VerifyToken(token, tokens.ControlTokenHash))
        {
            return (new Principal
            {
                SubjectId = $"share:{id}:operator",
                Roles = StringSet.Of("admin"),
                Scopes = StringSet.Of("*"),
                AdminSessionScope = id, // the link's own session, wherever this principal ends up
                TunnelShareRole = "operator",
            }, token);
        }

        return TunnelTokens.VerifyToken(token, tokens.ShareTokenHash)
            ? (new Principal
            {
                SubjectId = $"share:{id}:viewer",
                Roles = StringSet.Of("viewer"),
                Scopes = StringSet.Of("session.read"),
                TunnelShareRole = "viewer",
            }, token)
            : null;
    }

    /// <summary>
    /// Whether the caller may connect as the worker of tunnel <paramref name="workerId"/>:
    /// with the token the tunnel was opened with or the server's own. A tunnel nobody
    /// opened here has none, and its client is admitted like any worker.
    /// </summary>
    private bool MayServeTunnel(HttpContext ctx, string workerId)
    {
        var provided = WorkerBearerAuthentication.Presented(ctx.Request.Headers.Authorization);
        var tokens = EnsureTunnelStore().GetToken(workerId);
        if (tokens is not { WorkerTokenHash.Length: > 0 } ? _deps.Hub.AdmitsWorker(provided) : _deps.Hub.IsWorkerToken(provided))
        {
            // Nothing that becomes of the tunnel's token is about this agent.
            _visits.Close(VisitOf(ctx)!);
            return true;
        }

        if (tokens is null || !IsTheTunnelsAgent(provided, ctx.Connection.RemoteIpAddress?.ToString(), tokens, _clock.Wall())) return false;
        LetIn(ctx, grounds => grounds with { AgentToken = provided });
        return true;
    }

    /// <summary>Whether <paramref name="provided"/> is the tunnel's token still, from the address it was given to if it is bound to that.</summary>
    internal static bool IsTheTunnelsAgent(string provided, string? address, TokenRecord tokens, double now) =>
        (tokens.IssuedIp is null || tokens.IssuedIp == address)
        && now < tokens.ExpiresAt
        && TunnelTokens.VerifyToken(provided, tokens.WorkerTokenHash);
}
