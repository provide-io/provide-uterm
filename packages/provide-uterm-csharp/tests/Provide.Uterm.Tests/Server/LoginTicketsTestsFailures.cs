//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Routing;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Server;

public sealed class LoginTicketsTestsFailures
{
    [Theory]
    [InlineData(null)]
    [InlineData("Basic example")]
    [InlineData("Bearer")]
    [InlineData("Bearer not-a-valid-jwt")]
    public async Task MintRequiresAnAuthenticatedBearer(string? authorization)
    {
        var config = UtermServerConfig.Default();
        config.Auth.Mode = "jwt";
        await using var server = new UtermServer(new ServerDeps
        {
            Hub = new TermHub(new TermHubConfig()),
            Auth = new LocalIdentityProvider(config.Auth),
            Authz = new AuthorizationService(),
            Config = config,
            Registry = new InMemorySessionRegistry(config.Sessions),
        });
        var app = server.Build();

        // The normal pipeline already rejects anonymous requests. Exercise the
        // mapped handler itself to check its independent bearer requirement.
        var endpoint = Assert.Single(server.Endpoints.OfType<RouteEndpoint>(), route =>
            route.RoutePattern.RawText == "/auth/ticket" &&
            route.Metadata.GetMetadata<IHttpMethodMetadata>()!.HttpMethods.Contains(HttpMethods.Post));
        using var body = new MemoryStream();
        var context = new DefaultHttpContext { RequestServices = app.Services };
        context.Connection.RemoteIpAddress = IPAddress.Loopback;
        context.Request.Method = HttpMethods.Post;
        context.Request.Path = "/auth/ticket";
        if (authorization is not null) context.Request.Headers.Authorization = authorization;
        context.Response.Body = body;

        await endpoint.RequestDelegate!(context);

        Assert.Equal(StatusCodes.Status401Unauthorized, context.Response.StatusCode);
        using var json = JsonDocument.Parse(body.ToArray());
        Assert.Equal("authentication required", json.RootElement.GetProperty("detail").GetString());
        Assert.False(json.RootElement.TryGetProperty("ticket", out _));
        Assert.Equal(0, server.LoginTicketStore.Count);
    }
}
