//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;

namespace Provide.Uterm.Server;

/// <summary>
/// Hands on a request once all of its body is here, if that is no longer than
/// <see cref="MaxBodyBytes"/>. Port of <c>server/body_limit.py</c>.
/// </summary>
/// <remarks>
/// Not a check in the routes, which read their bodies in several ways. The body is waited
/// for and not only counted on its way: a route that has it cut off may take what it got
/// for the whole, or for none.
/// </remarks>
internal sealed class RequestBodyLimit(RequestDelegate next)
{
    /// <summary>
    /// The longest body of a request, in bytes. No route takes more; one that has to is let
    /// through here by its name.
    /// </summary>
    internal const int MaxBodyBytes = 2 * 1024 * 1024;

    /// <summary>
    /// How long whoever sends a longer one may go on. A connection that is closed with
    /// something unread in it may take the answer with it.
    /// </summary>
    internal static readonly TimeSpan Linger = TimeSpan.FromSeconds(1);

    public async Task InvokeAsync(HttpContext context)
    {
        if (context.WebSockets.IsWebSocketRequest)
        {
            await next(context).ConfigureAwait(false);
            return;
        }

        // The limit is this one, and not the web server's own, which breaks off the connection.
        context.Features.Get<IHttpMaxRequestBodySizeFeature>()!.MaxRequestBodySize = null;
        if (context.Request.ContentLength > MaxBodyBytes || await ReadAsync(context).ConfigureAwait(false) is not { } body)
        {
            await RefuseAsync(context).ConfigureAwait(false);
            return;
        }

        context.Request.Body = body;
        await next(context).ConfigureAwait(false);
    }

    /// <summary>The body, or null if it is too long.</summary>
    private static async Task<MemoryStream?> ReadAsync(HttpContext context)
    {
        var body = new MemoryStream();
        var buffer = new byte[1 << 14];
        while (await context.Request.Body.ReadAsync(buffer, context.RequestAborted).ConfigureAwait(false) is var read and > 0)
        {
            if (body.Length + read > MaxBodyBytes) return null;
            body.Write(buffer, 0, read);
        }

        body.Position = 0;
        return body;
    }

    private static async Task RefuseAsync(HttpContext context)
    {
        var answer = "{\"detail\":\"request body too large\"}"u8.ToArray();
        context.Response.StatusCode = StatusCodes.Status413PayloadTooLarge;
        context.Response.ContentType = "application/json";
        context.Response.ContentLength = answer.Length;
        context.Response.Headers.Connection = "close";
        await context.Response.Body.WriteAsync(answer, context.RequestAborted).ConfigureAwait(false);
        await context.Response.CompleteAsync().ConfigureAwait(false);
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(context.RequestAborted);
        limit.CancelAfter(Linger);
        try
        {
            await context.Request.Body.CopyToAsync(Stream.Null, limit.Token).ConfigureAwait(false);
        }
        catch (Exception error) when (error is OperationCanceledException or IOException)
        {
            // It has had its time, or has gone.
        }
    }
}
