//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Microsoft.AspNetCore.Routing;
using Microsoft.AspNetCore.Routing.Patterns;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What somebody who does not say who they are gets: 401, on every route but the few that
/// have to answer before a caller can be known. Python hangs its
/// <c>_require_authenticated</c> on every router; the same four are open there.
/// </summary>
public sealed class StrangersTests
{
    /// <summary>The four, and three sockets that ask for themselves once somebody opens them.</summary>
    private static readonly string[] Open =
    [
        "/api/health", "/healthz", "/readyz", "/s/{sessionId}", "/tunnel/{workerId}", "/ws/browser/{workerId}/term", "/ws/worker/{workerId}/term",
    ];

    [Fact]
    public async Task A_stranger_is_asked_who_they_are_on_every_route()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Auth.WorkerBearerToken = new string('w', 40) });
        using var stranger = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false }) { BaseAddress = new Uri(server.BaseUrl) };
        var routes = server.Server.Endpoints.OfType<RouteEndpoint>().ToList();
        Assert.True(routes.Count > 60, $"only {routes.Count} routes were found");

        var answers = new List<string>();
        foreach (var route in routes)
        {
            var path = string.Concat(route.RoutePattern.PathSegments.Select(s => "/" + string.Concat(s.Parts.Select(p => p switch
            {
                RoutePatternLiteralPart literal => literal.Content,
                _ => C100Server.Session,
            }))));
            foreach (var method in route.Metadata.GetMetadata<HttpMethodMetadata>()?.HttpMethods ?? ["GET"])
            {
                using var request = new HttpRequestMessage(new HttpMethod(method), path);
                using var answer = await stranger.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
                if (answer.StatusCode != HttpStatusCode.Unauthorized)
                {
                    answers.Add($"{method} {route.RoutePattern.RawText}: {(int)answer.StatusCode}");
                }
                else
                {
                    Assert.Equal("authentication required", (await C100Server.ReadJsonAsync(answer)).GetProperty("detail").GetString());
                }
            }
        }

        Assert.Equal(Open, answers.Select(a => a.Split(' ', ':')[1]).Order(StringComparer.Ordinal));
    }

    [Fact]
    public async Task What_is_no_route_is_still_not_one()
    {
        await using var server = await C100Server.StartAsync();
        using var stranger = server.Http();
        Assert.Equal(HttpStatusCode.NotFound, (await stranger.GetAsync("/api/nothing")).StatusCode);
        Assert.Equal(HttpStatusCode.MethodNotAllowed, (await stranger.DeleteAsync("/api/health")).StatusCode);
    }
}
