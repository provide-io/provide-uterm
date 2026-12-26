//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>The metrics are for whoever is logged in, a viewer's key included, and for nobody else.</summary>
public sealed class MetricsRoutesTests
{
    /// <summary>An identity service that knows one person, by a token.</summary>
    private sealed class KnowsVera : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            using var asked = JsonDocument.Parse(await request.Content!.ReadAsStringAsync(cancellationToken));
            var headers = asked.RootElement.GetProperty("headers");
            if (!headers.TryGetProperty("authorization", out var token) || token.GetString() != "Bearer vera")
            {
                return new HttpResponseMessage(HttpStatusCode.Unauthorized);
            }

            var nonce = asked.RootElement.GetProperty("nonce").GetString();
            return new HttpResponseMessage
            {
                Content = new StringContent(JsonSerializer.Serialize(new { subject_id = "vera", roles = new[] { "viewer" }, nonce })),
            };
        }
    }

    [Fact]
    public async Task The_metrics_need_a_login_as_in_the_reference()
    {
        foreach (var group in Rows("metricsroutes_golden.json", "rows", 120)
                     .GroupBy(row => (Mode: Text(row, "mode")!, Keys: row.GetProperty("api_keys").GetBoolean())))
        {
            var (mode, apiKeys) = group.Key;
            var keys = new ApiKeyStore();
            using var service = new HttpClient(new KnowsVera());
            await using var server = await C100Server.StartAsync(new()
            {
                Configure = config => config.Sessions.Clear(),
                Deps = (config, hub) =>
                {
                    config.Auth.Mode = mode;
                    config.Auth.ApiKeysEnabled = apiKeys;
                    config.Auth.HeaderModeAcknowledged = true;
                    config.Auth.WebhookIdpUrl = "http://127.0.0.1:1/idp";
                    config.Auth.WebhookIdpRequireSignedResponse = false;
                    var deps = C100Server.Default(config, hub, keys);
                    return mode == "webhook"
                        ? new ServerDeps
                        {
                            Hub = deps.Hub,
                            Auth = new WebhookIdentityProvider(config.Auth, httpClient: service),
                            Authz = deps.Authz,
                            Config = config,
                            Registry = deps.Registry,
                            ApiKeys = keys,
                            Profiles = deps.Profiles,
                            Version = deps.Version,
                        }
                        : deps;
                },
            });
            var (key, _) = keys.Create("monitoring", StringSet.Of("viewer"), null, "acme");
            foreach (var row in group)
            {
                using var request = new HttpRequestMessage(HttpMethod.Get, Text(row, "path"));
                foreach (var (name, value) in Shown(Text(row, "caller")!, mode, key, server)) request.Headers.Add(name, value);
                using var http = server.Http();
                using var answer = await http.SendAsync(request);
                Assert.Equal((row.GetRawText(), row.GetProperty("status").GetInt32()), (row.GetRawText(), (int)answer.StatusCode));
            }
        }
    }

    private static (string Name, string Value)[] Shown(string caller, string mode, string key, C100Server server) => caller switch
    {
        "nobody" => [],
        "a made-up token" => [("Authorization", "Bearer nobody.knows.it")],
        "a made-up key" => [("X-API-Key", "nobody-knows-it")],
        "a login" when mode == "header" => [("X-Uterm-Principal", "vera"), ("X-Uterm-Role", "viewer")],
        "a login" when mode == "webhook" => [("Authorization", "Bearer vera")],
        "a login" => [("Authorization", "Bearer " + server.Token("vera", "viewer"))],
        "a viewer's key" => [("X-API-Key", key)],
        "a viewer's key as a bearer token" => [("Authorization", "Bearer " + key)],
        _ => throw new InvalidOperationException(caller),
    };
}
