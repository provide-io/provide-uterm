//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A session's webhooks end with it. One that stayed would hand whoever registered it
/// the output of the next session of that name, which may be somebody else's.
/// </summary>
public sealed class WebhookSessionEndTests
{
    private const string Receiver = "https://receiver.example/hook";

    /// <summary>Every name is a public address; <see cref="Asked"/> runs before it is told.</summary>
    private sealed class Resolver : IHostResolver
    {
        public Func<Task>? Asked { get; set; }

        public async Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default)
        {
            if (Asked is { } asked) await asked();
            return [IPAddress.Parse("93.184.216.34")];
        }
    }

    private static async Task<(C100Server Server, HttpClient Admin, Resolver Resolver)> StartAsync()
    {
        var resolver = new Resolver();
        var server = await C100Server.StartAsync(new()
        {
            Deps = (config, hub) => C100Server.Default(config, hub, webhooks: new WebhookManager(
                resolver: resolver, delivery: new WebhookDeliveryOptions { EventBus = hub.EventBus })),
        });
        server.Server.EphemeralGrace = TimeSpan.FromMilliseconds(1);
        var admin = server.Http(server.AdminToken);
        foreach (var id in new[] { "ends", "stays" })
        {
            (await admin.PostAsync("/api/sessions", C100Server.Json(new { session_id = id, ephemeral = true }))).EnsureSuccessStatusCode();
        }

        return (server, admin, resolver);
    }

    private static Task<HttpResponseMessage> RegisterAsync(HttpClient admin, string id) =>
        admin.PostAsync($"/api/sessions/{id}/webhooks", C100Server.Json(new { url = Receiver }));

    private static async Task<int> CountAsync(HttpClient admin, string id) =>
        (await C100Server.ReadJsonAsync(await admin.GetAsync($"/api/sessions/{id}/webhooks"))).GetProperty("webhooks").GetArrayLength();

    [Theory]
    [InlineData("deleted")]
    [InlineData("deleted with others")]
    [InlineData("abandoned")]
    public async Task They_go_however_the_session_ends(string how)
    {
        var (server, admin, _) = await StartAsync();
        await using var _s = server;
        using var _a = admin;
        (await RegisterAsync(admin, "ends")).EnsureSuccessStatusCode();
        (await RegisterAsync(admin, "ends")).EnsureSuccessStatusCode();
        (await RegisterAsync(admin, "stays")).EnsureSuccessStatusCode();
        Assert.Equal((2, 1), (server.Hub.EventBus.SubscriberCount("ends"), server.Hub.EventBus.SubscriberCount("stays")));

        if (how == "deleted") (await admin.DeleteAsync("/api/sessions/ends")).EnsureSuccessStatusCode();
        if (how == "deleted with others")
        {
            using var all = new HttpRequestMessage(HttpMethod.Delete, "/api/sessions") { Content = C100Server.Json(new { filter = new { } }) };
            (await admin.SendAsync(all)).EnsureSuccessStatusCode();
        }

        if (how == "abandoned")
        {
            using (var browser = await server.BrowserAsync(server.AdminToken, "ends")) await C100Server.NextMessageAsync(browser);
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (server.Hub.EventBus.SubscriberCount("ends") > 0) await Task.Delay(5, limit.Token);
        }

        // Nothing listens any more, and the next of the name starts with none.
        var others = how == "deleted with others" ? 0 : 1;
        Assert.Equal((0, others), (server.Hub.EventBus.SubscriberCount("ends"), server.Hub.EventBus.SubscriberCount("stays")));
        await AgainAsync(admin);
        Assert.Equal(0, await CountAsync(admin, "ends"));
    }

    /// <summary>A delete holds the name for a moment longer, for which a create waits or is refused.</summary>
    private static async Task AgainAsync(HttpClient admin)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (!(await admin.PostAsync("/api/sessions", C100Server.Json(new { session_id = "ends" }), limit.Token)).IsSuccessStatusCode)
        {
            await Task.Delay(5, limit.Token);
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task One_registered_while_the_session_ends_does_not_stay(bool madeAgain)
    {
        var (server, admin, resolver) = await StartAsync();
        await using var _s = server;
        using var _a = admin;
        resolver.Asked = async () =>
        {
            (await admin.DeleteAsync("/api/sessions/ends")).EnsureSuccessStatusCode();
            if (madeAgain) await AgainAsync(admin);
        };

        var late = await RegisterAsync(admin, "ends");
        Assert.Equal((HttpStatusCode.NotFound, """{"detail":"unknown session: ends"}"""), (late.StatusCode, await late.Content.ReadAsStringAsync()));
        Assert.Equal(0, server.Hub.EventBus.SubscriberCount("ends"));
    }

    /// <summary>
    /// The recorded lives of a webhook, testdata/reports_golden.json. What an event of the
    /// next session reaches is what still listens under the name.
    /// </summary>
    [Fact]
    public async Task A_webhook_lives_as_long_as_the_reference_lets_it()
    {
        foreach (var row in Rows("reports_golden.json", "webhook_lifetime", 6))
        {
            var (server, admin, resolver) = await StartAsync();
            await using var _s = server;
            using var _a = admin;
            async Task HappenAsync()
            {
                foreach (var step in row.GetProperty("meanwhile").EnumerateArray().Select(step => step.GetString()))
                {
                    if (step == "create")
                    {
                        await AgainAsync(admin);
                        continue;
                    }

                    using var end = new HttpRequestMessage(HttpMethod.Delete, step == "delete" ? "/api/sessions/ends" : "/api/sessions") { Content = C100Server.Json(new { filter = new { } }) };
                    (await admin.SendAsync(end)).EnsureSuccessStatusCode();
                }
            }

            var during = Text(row, "when") == "during";
            resolver.Asked = during ? HappenAsync : null;
            var answer = await RegisterAsync(admin, "ends");
            if (!during) await HappenAsync();
            var listening = server.Hub.EventBus.SubscriberCount("ends");
            Assert.Equal(
                (row.ToString(), row.GetProperty("registered").GetInt32(), row.GetProperty("delivered").GetArrayLength()),
                (row.ToString(), (int)answer.StatusCode, listening));
            if (server.Deps.Registry.TryGetDefinition("ends", out _)) Assert.Equal(row.GetProperty("listed").GetInt32(), await CountAsync(admin, "ends"));
        }
    }
}
