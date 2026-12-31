//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Reflection;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Microsoft.AspNetCore.Routing.Patterns;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What somebody who does not say who they are gets: 401, on every route and every socket
/// but the few that have to answer before a caller can be known. Python hangs its
/// <c>_require_authenticated</c> on every router; the same are open there.
/// </summary>
public sealed partial class StrangersTests
{
    [GeneratedRegex(@"\{[^}]*\}")]
    private static partial Regex PathValue();

    /// <summary>
    /// Everything that answers a stranger, and what: first what is asked for as a page is,
    /// then what is opened as a socket is. The scripts and styles of the pages are no
    /// routes but files, and open wherever a server is given any, as in Python.
    /// </summary>
    private static readonly string[] Open =
    [
        "GET /api/health: 200",
        "GET /auth/ticket: 401", // A missing ticket is answered as invalid or expired.
        "GET /healthz: 200",
        "GET /readyz: 200",
        "GET /s/{sessionId}: 302",
        "GET /tunnel/{workerId}: 400",
        "GET /ws/browser/{workerId}/term: 400",
        "GET /ws/worker/{workerId}/term: 400",
        "socket /api/health: 200",
        "socket /healthz: 200",
        "socket /readyz: 200",
    ];

    /// <summary>What a stranger is told on every route of a server, but for the 401 of the gate.</summary>
    private static async Task<List<string>> AnswersAsync(C100Server server)
    {
        using var stranger = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false }) { BaseAddress = new Uri(server.BaseUrl) };
        var answers = new List<string>();
        foreach (var route in server.Server.Endpoints.OfType<RouteEndpoint>())
        {
            var path = string.Concat(route.RoutePattern.PathSegments.Select(s => "/" + string.Concat(s.Parts.Select(p => p switch
            {
                RoutePatternLiteralPart literal => literal.Content,
                _ => C100Server.Session,
            }))));
            var methods = route.Metadata.GetMetadata<HttpMethodMetadata>()?.HttpMethods ?? ["GET"];
            foreach (var method in methods)
            {
                using var request = new HttpRequestMessage(new HttpMethod(method), path);
                using var answer = await stranger.SendAsync(request, HttpCompletionOption.ResponseHeadersRead);
                var gate = answer.StatusCode == HttpStatusCode.Unauthorized
                    && answer.Content.Headers.ContentType?.MediaType == "application/json"
                    && (await C100Server.ReadJsonAsync(answer)).GetProperty("detail").GetString() == "authentication required";
                if (!gate) answers.Add($"{method} {route.RoutePattern.RawText}: {(int)answer.StatusCode}");
            }

            if (methods.Contains("GET") && await OpenedAsync(new Uri($"ws{server.BaseUrl[4..]}{path}")) is { } opened)
            {
                answers.Add($"socket {route.RoutePattern.RawText}: {opened}");
            }
        }

        return [.. answers.Order(StringComparer.Ordinal)];
    }

    /// <summary>What becomes of a socket that a stranger opens; null when it is refused with 401.</summary>
    private static async Task<string?> OpenedAsync(Uri uri)
    {
        using var socket = new ClientWebSocket();
        socket.Options.CollectHttpResponseDetails = true;
        try
        {
            await socket.ConnectAsync(uri, CancellationToken.None);
        }
        catch (WebSocketException)
        {
            return socket.HttpStatusCode == HttpStatusCode.Unauthorized ? null : $"{(int)socket.HttpStatusCode}";
        }

        return await C100Server.NextMessageAsync(socket) is { } message
            ? $"is told {message}"
            : $"closed {(int)socket.CloseStatus!} {socket.CloseStatusDescription}";
    }

    [Fact]
    public async Task A_stranger_is_asked_who_they_are_on_every_route()
    {
        await using var server = await C100Server.StartAsync(new() { Configure = c => c.Auth.WorkerBearerToken = new string('w', 40) });
        server.Hub.Conn.RegisterWorker(C100Server.Session, new RecordingWorker());
        var routes = server.Server.Endpoints.OfType<RouteEndpoint>().Count();
        Assert.True(routes > 60, $"only {routes} routes were found");
        Assert.Equal(Open, await AnswersAsync(server));
    }

    /// <summary>Every route that the reference has too answers a stranger as it does there.</summary>
    [Fact]
    public async Task A_stranger_is_answered_as_by_the_reference()
    {
        static string Shape(string path) => PathValue().Replace(path, "{}");
        await using var server = await C100Server.StartAsync();
        var answers = await AnswersAsync(server);
        var here = server.Server.Endpoints.OfType<RouteEndpoint>()
            .SelectMany(route => (route.Metadata.GetMetadata<HttpMethodMetadata>()?.HttpMethods ?? ["WS"])
                .Select(method => (Key: $"{method} {Shape(route.RoutePattern.RawText!)}", Path: route.RoutePattern.RawText)))
            .ToDictionary(route => route.Key, route => route.Path);
        var compared = 0;
        foreach (var row in Rows("routeaccess_golden.json", "server", 118))
        {
            var (method, path) = (Text(row, "method")!, Text(row, "path")!);
            if (!here.TryGetValue($"{method} {Shape(path)}", out var mine)) continue;
            // The list has what is not refused by the gate with 401.
            var said = answers.FirstOrDefault(answer => answer.StartsWith($"{(method == "WS" ? "socket" : method)} {mine}: ", StringComparison.Ordinal));
            Assert.Equal((method, path, row.GetProperty("status").GetInt32()), (method, path, said is null ? 401 : int.Parse(said[^3..])));
            compared++;
        }

        Assert.True(compared > 60, $"only {compared} routes were compared");
    }

    /// <summary>
    /// The list is of what is open and not of what is known: a new route is behind the gate,
    /// and one that is let through it fails the test above until somebody writes it down.
    /// </summary>
    [Fact]
    public async Task A_new_route_that_is_open_is_noticed()
    {
        await using var server = await C100Server.StartAsync(new() { Start = false });
        var app = (WebApplication)typeof(UtermServer)
            .GetField("_app", BindingFlags.Instance | BindingFlags.NonPublic)!.GetValue(server.Server)!;
        app.MapGet("/new/{id}", () => "for those who are known");
        app.MapPost("/new/open", () => "for all").AllowAnonymous();
        app.Map("/new/socket", async (HttpContext context) =>
        {
            using var socket = await context.WebSockets.AcceptWebSocketAsync();
            await socket.CloseAsync(WebSocketCloseStatus.NormalClosure, "seen", CancellationToken.None);
        }).AllowAnonymous();
        await server.Server.StartAsync();

        var added = (await AnswersAsync(server)).Except(Open);
        Assert.Equal(["GET /new/socket: 500", "POST /new/open: 200", "socket /new/socket: closed 1000 seen"], added);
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
