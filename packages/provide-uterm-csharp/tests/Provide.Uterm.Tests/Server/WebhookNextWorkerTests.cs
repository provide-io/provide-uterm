//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.Json;
using System.Threading.Channels;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// Which events a session's webhook gets, testdata/sessionwebhooks_golden.json. It belongs
/// to the session and not to the worker, so it goes on with the session's next one, while
/// whoever follows the events of a worker is told that it has gone.
/// </summary>
public sealed class WebhookNextWorkerTests
{
    private const string Corpus = "sessionwebhooks_golden.json";
    private const string Hook = "https://93.184.216.34/hook";
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(20);

    /// <summary>Takes every delivery, and hands on the screens in it.</summary>
    private sealed class Receiver : HttpMessageHandler
    {
        private readonly Channel<string> _screens = Channel.CreateUnbounded<string>();

        public async Task<string> NextAsync() => await _screens.Reader.ReadAsync().AsTask().WaitAsync(Patience);

        public int Waiting => _screens.Reader.Count;

        public async Task HasAsync(int screens)
        {
            using var limit = new CancellationTokenSource(Patience);
            while (Waiting < screens) await Task.Delay(5, limit.Token);
        }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            using var body = JsonDocument.Parse(await request.Content!.ReadAsStringAsync(cancellationToken));
            var said = body.RootElement.TryGetProperty("event", out var wrapped) ? wrapped : body.RootElement;
            if (said.GetProperty("type").GetString() == "snapshot")
            {
                _screens.Writer.TryWrite(said.GetProperty("data").GetProperty("screen").GetString()!);
            }

            return new HttpResponseMessage(HttpStatusCode.OK);
        }
    }

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    private static async Task<(C100Server Server, HttpClient Admin, Receiver Receiver)> StartAsync()
    {
        var receiver = new Receiver();
        var server = await C100Server.StartAsync(new()
        {
            Configure = config => config.Sessions[^1].AutoStart = false,
            Deps = (config, hub) => C100Server.Default(config, hub, webhooks: new WebhookManager(
                delivery: new WebhookDeliveryOptions { EventBus = hub.EventBus, Transport = receiver })),
        });
        return (server, server.Http(server.AdminToken), receiver);
    }

    private static readonly Uri Hooks = new($"/api/sessions/{C100Server.Session}/webhooks", UriKind.Relative);

    private static Task<HttpResponseMessage> RegisterAsync(HttpClient admin, JsonElement eventTypes) =>
        admin.PostAsync(Hooks, C100Server.Json(new { url = Hook, event_types = eventTypes }));

    private static string? Detail(JsonElement answer) => answer.TryGetProperty("detail", out var detail) ? detail.GetString() : null;

    [Fact]
    public async Task A_webhook_that_no_event_can_reach_is_refused()
    {
        foreach (var row in Rows(Corpus, "event_types", 15))
        {
            var (server, admin, _) = await StartAsync();
            await using var _s = server;
            using var _a = admin;
            using var answer = await RegisterAsync(admin, row.GetProperty("event_types"));
            var said = await C100Server.ReadJsonAsync(answer);
            var listed = (await C100Server.ReadJsonAsync(await admin.GetAsync(Hooks))).GetProperty("webhooks").GetArrayLength();
            Assert.Equal(
                (row.GetRawText(), row.GetProperty("status").GetInt32(), Detail(row), row.GetProperty("listed").GetInt32()),
                (row.GetRawText(), (int)answer.StatusCode, Detail(said), listed));
        }
    }

    [Fact]
    public async Task It_goes_on_with_the_next_worker()
    {
        foreach (var row in Rows(Corpus, "lives", 10))
        {
            var name = Text(row, "name");
            var (server, admin, receiver) = await StartAsync();
            await using var _s = server;
            using var _a = admin;
            var steps = row.GetProperty("steps").EnumerateArray().Select(step => step.GetString()!).ToList();
            if (!steps.Contains("register")) (await RegisterAsync(admin, row.GetProperty("event_types"))).EnsureSuccessStatusCode();
            var worker = new Silent();
            foreach (var step in steps)
            {
                switch (step)
                {
                    case "connect":
                        Assert.True(server.Hub.Conn.RegisterWorker(C100Server.Session, worker = new Silent()));
                        break;
                    case "disconnect" or "disconnect at once":
                        Assert.True((await server.Hub.Conn.ReconcileWorkerDisconnectAsync(C100Server.Session, worker)).Reconciled);
                        if (step != "disconnect") Assert.True(server.Hub.Conn.RegisterWorker(C100Server.Session, worker = new Silent()));
                        break;
                    case "kick":
                        Assert.True(server.Hub.Conn.DisconnectWorker(C100Server.Session));
                        break;
                    case "delete":
                        // It ends a delivery that is under way, so what was shown has to have arrived.
                        await receiver.HasAsync(row.GetProperty("delivered").GetArrayLength());
                        (await admin.DeleteAsync(new Uri($"/api/sessions/{C100Server.Session}", UriKind.Relative))).EnsureSuccessStatusCode();
                        break;
                    case "register":
                        (await RegisterAsync(admin, row.GetProperty("event_types"))).EnsureSuccessStatusCode();
                        break;
                    case "wait":
                        break;
                    default:
                        server.Hub.AppendEventData(C100Server.Session, "snapshot", new() { ["screen"] = step["show ".Length..] });
                        break;
                }
            }

            // One at a time and in order, so that whatever came too much came before the last.
            foreach (var screen in row.GetProperty("delivered").EnumerateArray())
            {
                Assert.Equal((name, screen.GetString()), (name, await receiver.NextAsync()));
            }

            Assert.Equal(0, receiver.Waiting);
            Assert.Equal((name, row.GetProperty("listed").GetBoolean()), (name, server.Deps.Webhooks!.ListWebhooks(C100Server.Session).Count == 1));
        }
    }

    /// <summary>What happens right after the answer is heard: the hook listens before it is said to.</summary>
    [Fact]
    public async Task It_hears_what_happens_from_the_answer_on()
    {
        var (server, admin, receiver) = await StartAsync();
        await using var _s = server;
        using var _a = admin;
        Assert.True(server.Hub.Conn.RegisterWorker(C100Server.Session, new Silent()));
        for (var i = 0; i < 30; i++)
        {
            using var answer = await RegisterAsync(admin, JsonElement.Parse("""["snapshot"]"""));
            server.Hub.AppendEventData(C100Server.Session, "snapshot", new() { ["screen"] = $"{i}" });
            Assert.Equal(System.Net.HttpStatusCode.OK, answer.StatusCode);
            Assert.Equal($"{i}", await receiver.NextAsync());
            var hook = (await C100Server.ReadJsonAsync(answer)).GetProperty("webhook_id").GetString();
            (await admin.DeleteAsync(new Uri($"{Hooks}/{hook}", UriKind.Relative))).EnsureSuccessStatusCode();
        }
    }

    /// <summary>A poll and a stream end with the worker, however it goes.</summary>
    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Whoever_follows_a_worker_is_told_that_it_has_gone(bool kicked)
    {
        var (server, admin, _) = await StartAsync();
        await using var _s = server;
        using var _a = admin;
        var worker = new Silent();
        Assert.True(server.Hub.Conn.RegisterWorker(C100Server.Session, worker));
        var poll = admin.GetAsync(new Uri($"/api/sessions/{C100Server.Session}/events/watch?timeout_ms=30000&event_types=none", UriKind.Relative));
        using var stream = await admin.GetStreamAsync(new Uri($"/api/sessions/{C100Server.Session}/events/stream?event_types=none", UriKind.Relative));
        using var limit = new CancellationTokenSource(Patience);
        while (server.Hub.EventBus.SubscriberCount(C100Server.Session) < 2) await Task.Delay(5, limit.Token);

        if (kicked) Assert.True(server.Hub.Conn.DisconnectWorker(C100Server.Session));
        else await server.Hub.Conn.ReconcileWorkerDisconnectAsync(C100Server.Session, worker);

        using var answer = await poll.WaitAsync(Patience);
        Assert.False((await C100Server.ReadJsonAsync(answer)).GetProperty("timed_out").GetBoolean());
        using var reader = new StreamReader(stream);
        Assert.EndsWith("data: {\"type\":\"worker_disconnected\"}\n\n", await reader.ReadToEndAsync(limit.Token), StringComparison.Ordinal);
    }
}
