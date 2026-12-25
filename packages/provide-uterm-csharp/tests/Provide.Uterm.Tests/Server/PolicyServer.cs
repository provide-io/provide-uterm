//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A policy engine that a server under test asks over HTTP, as in production.
/// Its answers are signed, and it keeps every question, so that a test can tell
/// a decision that was asked for from one that came about some other way.
/// </summary>
internal sealed class PolicyServer : IAsyncDisposable
{
    private const string Secret = "policy-secret"; // pragma: allowlist secret

    private readonly WebApplication _app;

    private PolicyServer(WebApplication app) => _app = app;

    /// <summary>Its answer: an action, or <c>unavailable</c> to fail.</summary>
    public string Decision { get; set; } = "allow";

    public ConcurrentQueue<JsonElement> Questions { get; } = new();

    /// <summary>Whether there were questions, and all of them were signed.</summary>
    public bool AskedSigned { get; private set; }

    public static async Task<PolicyServer> StartAsync(string decision)
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseUrls("http://127.0.0.1:0");
        var server = new PolicyServer(builder.Build()) { Decision = decision };
        server._app.MapPost("/policy", server.AnswerAsync);
        await server._app.StartAsync();
        return server;
    }

    /// <summary>Points a server under test here.</summary>
    public void Govern(UtermServerConfig config)
    {
        var address = _app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.Single();
        config.Governance.PolicyWebhookUrl = address + "/policy";
        config.Governance.PolicyWebhookSecret = Secret;
        config.Governance.PolicyWebhookTimeoutS = 10;
    }

    private async Task AnswerAsync(HttpContext context)
    {
        using var buffer = new MemoryStream();
        await context.Request.Body.CopyToAsync(buffer);
        var body = buffer.ToArray();
        AskedSigned = (Questions.IsEmpty || AskedSigned) && WebhookSigning.VerifyWebhookSignature(
            Secret,
            body,
            context.Request.Headers["X-Uterm-Signature"].ToString(),
            context.Request.Headers["X-Uterm-Timestamp"].ToString(),
            WebhookSigning.DefaultMaxAgeS,
            WebhookSigning.WallClock());
        Questions.Enqueue(JsonDocument.Parse(body).RootElement.Clone());
        if (Decision == "unavailable")
        {
            context.Response.StatusCode = 503;
            return;
        }

        var answer = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new { action = Decision, reason = "fixture_" + Decision }));
        var timestamp = WebhookSigning.FormatTimestamp(WebhookSigning.WallClock());
        context.Response.Headers["X-Uterm-Timestamp"] = timestamp;
        context.Response.Headers["X-Uterm-Signature"] = WebhookSigning.BuildWebhookSignature(Secret, answer, timestamp);
        await context.Response.Body.WriteAsync(answer);
    }

    public ValueTask DisposeAsync() => _app.DisposeAsync();
}
