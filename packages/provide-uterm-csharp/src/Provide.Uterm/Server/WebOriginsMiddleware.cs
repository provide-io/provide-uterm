//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Primitives;

namespace Provide.Uterm.Server;

/// <summary>
/// Which web pages may talk to the server (<c>server.allowed_origins</c>): CORS for
/// HTTP, and a gate for WebSocket connections, which CORS does not cover. Port of
/// Python's <c>WebSocketOriginMiddleware</c> and the CORS middleware beside it.
/// </summary>
/// <remarks>
/// Both read the list without case and without a trailing slash. Python does so for
/// WebSocket connections only.
/// </remarks>
internal sealed class WebOriginsMiddleware
{
    private static readonly string[] Methods = ["GET", "POST", "OPTIONS"];

    /// <summary>The headers a page may always send, and those of this server.</summary>
    private static readonly string[] Headers =
        ["Accept", "Accept-Language", "Authorization", "Content-Language", "Content-Type", "X-Request-ID"];

    /// <summary>How long a browser may keep the answer to a preflight, in seconds.</summary>
    private const string MaxAge = "600";

    private readonly RequestDelegate _next;
    private readonly Action<string> _warn;
    private readonly HashSet<string> _allowed;

    public WebOriginsMiddleware(RequestDelegate next, IEnumerable<string> allowed, Action<string> warn)
    {
        _next = next;
        _warn = warn;
        _allowed = [.. allowed.Select(Normal)];
    }

    public Task InvokeAsync(HttpContext context)
    {
        var origin = context.Request.Headers.Origin;
        if (context.WebSockets.IsWebSocketRequest)
        {
            // No browser leaves its origin out, and other clients have no page
            // somebody else could have written.
            if (origin.Count == 0 || IsListed(origin) || IsOwn(origin, context.Request))
            {
                return _next(context);
            }

            _warn($"websocket_origin_rejected origin={origin}");
            context.Response.StatusCode = StatusCodes.Status403Forbidden;
            return context.Response.WriteAsJsonAsync(new { detail = "origin not allowed" });
        }

        if (_allowed.Count == 0)
        {
            return _next(context);
        }

        var response = context.Response.Headers;
        response.AccessControlAllowCredentials = "true";
        if (origin.Count > 0 && IsListed(origin))
        {
            response.AccessControlAllowOrigin = origin;
        }

        if (HttpMethods.IsOptions(context.Request.Method)
            && origin.Count > 0
            && context.Request.Headers.AccessControlRequestMethod is { Count: > 0 } method)
        {
            return AnswerPreflightAsync(context, origin, method.ToString());
        }

        response.Append("Vary", "Origin");
        return _next(context);
    }

    private Task AnswerPreflightAsync(HttpContext context, StringValues origin, string method)
    {
        var wanted = context.Request.Headers.AccessControlRequestHeaders;
        var refused = new List<string>();
        if (!IsListed(origin))
        {
            refused.Add("origin");
        }

        if (!Methods.Contains(method))
        {
            refused.Add("method");
        }

        if (wanted.Count > 0
            && !wanted.ToString().Split(',').All(name => Headers.Contains(name.Trim(), StringComparer.OrdinalIgnoreCase)))
        {
            refused.Add("headers");
        }

        var response = context.Response;
        response.Headers.Vary = "Origin, Access-Control-Request-Method, Access-Control-Request-Headers";
        response.Headers.AccessControlAllowMethods = string.Join(", ", Methods);
        response.Headers.AccessControlAllowHeaders = string.Join(", ", Headers);
        response.Headers.AccessControlMaxAge = MaxAge;
        response.ContentType = "text/plain; charset=utf-8";
        response.StatusCode = refused.Count == 0 ? StatusCodes.Status200OK : StatusCodes.Status400BadRequest;
        return response.WriteAsync(refused.Count == 0 ? "OK" : "Disallowed CORS " + string.Join(", ", refused));
    }

    private static string Normal(string origin) => origin.TrimEnd('/').ToLowerInvariant();

    private bool IsListed(StringValues origin) => _allowed.Contains("*") || _allowed.Contains(Normal(origin.ToString()));

    /// <summary>
    /// Whether the page is one of this server's, as the client addressed it. Behind a
    /// proxy that adds TLS the public origin has to be listed.
    /// </summary>
    private static bool IsOwn(StringValues origin, HttpRequest request) =>
        request.Host.HasValue && Normal(origin.ToString()) == $"{request.Scheme}://{Normal(request.Host.Value!)}";
}
