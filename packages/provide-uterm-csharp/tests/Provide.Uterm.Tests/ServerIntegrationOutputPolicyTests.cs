//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// The output policy hides the same from a reader whichever way it reads a session,
/// against testdata/security_output_golden.json, a copy of the TypeScript corpus
/// gen_security_output_golden.py records from Python.
/// </summary>
public sealed class ServerIntegrationOutputPolicyTests
{
    private const string Corpus = "security_output_golden.json";
    private const string Worker = C100Server.Session;
    private static readonly RecordingWorker Terminal = new();

    /// <summary>One way to read the corpus' events: what it shows, as the corpus writes it down.</summary>
    private delegate Task<IEnumerable<JsonElement>> Reader(C100Server server, string role, string? pattern);

    [Fact]
    public Task The_event_ring_shows_a_role_what_its_policy_lets_it_see() => ReplayAsync(false, async (s, role, _) =>
    {
        using var http = s.Http(s.Token("alice", role));
        Publish(s.Hub);
        return (await SendAsync(http, "GET", $"/api/sessions/{Worker}/events")).Body.EnumerateArray();
    });

    [Fact]
    public Task The_events_of_a_lease_show_a_role_what_its_policy_lets_it_see() => ReplayAsync(false, async (s, role, _) =>
    {
        using var http = s.Http(s.Token("alice", role));
        Publish(s.Hub);
        using var admin = s.Http(s.AdminToken);
        var lease = (await SendAsync(admin, "POST", $"/worker/{Worker}/hijack/acquire", "{}")).Body;
        var (_, body) = await SendAsync(http, "GET", $"/worker/{Worker}/hijack/{Text(lease, "hijack_id")}/events");
        return body.GetProperty("events").EnumerateArray().Where(e => Text(e, "type") != "hijack_acquired");
    });

    [Fact]
    public Task The_long_poll_shows_a_role_what_its_policy_lets_it_see() => ReplayAsync(true, async (s, role, pattern) =>
    {
        using var http = s.Http(s.Token("alice", role));
        var watching = SendAsync(http, "GET", $"/api/sessions/{Worker}/events/watch?timeout_ms=20000{Query(pattern)}");
        await SubscribedAsync(s.Hub);
        Publish(s.Hub);
        s.Hub.EventBus.CloseWorker(Worker);
        return (await watching).Body.GetProperty("events").EnumerateArray();
    });

    [Fact]
    public Task The_stream_shows_a_role_what_its_policy_lets_it_see() => ReplayAsync(true, async (s, role, pattern) =>
    {
        using var http = s.Http(s.Token("alice", role));
        var streaming = StreamAsync(http, pattern);
        await SubscribedAsync(s.Hub);
        Publish(s.Hub);
        s.Hub.EventBus.CloseWorker(Worker);
        return await streaming;
    });

    /// <summary>A stream tells what happens from when it was opened, once each; the event ring has what was before.</summary>
    [Fact]
    public async Task A_stream_begins_with_what_happens_next()
    {
        await using var s = await StartAsync(null);
        using var http = s.Http(s.Token("alice", "viewer"));
        foreach (var before in new[] { "one", "two" }) s.Hub.AppendEventData(Worker, "term", new() { ["data"] = before });
        var streaming = StreamAsync(http, null);
        await SubscribedAsync(s.Hub);
        s.Hub.AppendEventData(Worker, "term", new() { ["data"] = "three" });
        s.Hub.EventBus.CloseWorker(Worker);
        Assert.Equal(["three"], (await streaming).Select(e => Text(e.GetProperty("data"), "data")));
    }

    /// <summary>A webhook reads as whoever registered it.</summary>
    [Fact]
    public Task A_webhook_is_sent_what_the_policy_lets_its_owner_see() => ReplayAsync(true, async (s, role, pattern) =>
    {
        var sent = new Deliveries();
        await using var manager = Webhooks(s.Hub, sent, []);
        manager.Register(Worker, "http://127.0.0.1/", null, pattern, null, p => s.Hub.EventViewFor(Reads(role), p));
        Publish(s.Hub);
        return sent.UntilLast(s.Hub).Select(b => b.GetProperty("event"));
    });

    [Fact]
    public async Task The_route_that_registers_a_webhook_gives_it_the_callers_view()
    {
        var policy = RoleOutputPolicy.Hiding("admin");
        await using var s = await StartAsync(policy, cfg => cfg.Webhooks.AllowLoopbackDestinations = true);
        using var http = s.Http(s.AdminToken);
        var (status, _) = await SendAsync(
            http, "POST", $"/api/sessions/{Worker}/webhooks", JsonSerializer.Serialize(new { url = s.BaseUrl + "/nowhere" }));
        Assert.Equal(200, status);
        s.Hub.AppendEventData(Worker, "term", new Dictionary<string, object?> { ["data"] = "SECRET-1" });
        for (var i = 0; i < 500 && policy.Asked.Count == 0; i++) await Task.Delay(10);
        var asked = Assert.Single(policy.Asked);
        Assert.Equal((Worker, "admin", "admin", "output"), (asked.WorkerId, asked.ClientId, asked.Role, asked.Action));
    }

    /// <summary>What must be hidden is not known when the policy fails, so nothing is sent; the next event may be.</summary>
    [Theory]
    [InlineData(false)]
    [InlineData(true)] // as a request to a policy engine that takes too long ends
    public async Task A_webhook_is_sent_nothing_while_the_policy_fails(bool timesOut)
    {
        var policy = RoleOutputPolicy.Hiding("viewer");
        await using var s = await StartAsync(policy);
        var sent = new Deliveries();
        var logged = new List<string>();
        await using var manager = Webhooks(s.Hub, sent, logged);
        var id = manager.Register(
            Worker, "http://127.0.0.1/", null, null, null, p => s.Hub.EventViewFor(Reads("viewer"), p)).WebhookId;

        policy.Fails = timesOut ? new TaskCanceledException("no answer") : new InvalidOperationException("no answer");
        s.Hub.AppendEventData(Worker, "term", new Dictionary<string, object?> { ["data"] = "SECRET-1" });
        for (var i = 0; i < 500 && logged.Count == 0; i++) await Task.Delay(10);
        policy.Fails = null;
        s.Hub.AppendEventData(Worker, "term", new Dictionary<string, object?> { ["data"] = "SECRET-2" });
        var delivered = sent.UntilLast(s.Hub);

        Assert.Equal([$"warn webhook_output_policy_failed webhook_id={id} error=no answer"], logged);
        Assert.Equal("[hidden]", Text(Assert.Single(delivered).GetProperty("event").GetProperty("data"), "data"));
    }

    /// <summary>A webhook that is taken back while the policy is asked ends without a word.</summary>
    [Fact]
    public async Task A_webhook_waiting_for_the_policy_can_be_taken_back()
    {
        var policy = new UnansweredPolicy();
        await using var s = await StartAsync(policy);
        var sent = new Deliveries();
        var logged = new List<string>();
        await using var manager = Webhooks(s.Hub, sent, logged);
        manager.Register(Worker, "http://127.0.0.1/", null, null, null, p => s.Hub.EventViewFor(Reads("viewer"), p));
        s.Hub.AppendEventData(Worker, "term", new Dictionary<string, object?> { ["data"] = "SECRET-1" });
        await policy.Asked.Task.WaitAsync(TimeSpan.FromSeconds(10));

        await manager.ShutdownAsync().WaitAsync(TimeSpan.FromSeconds(10));

        Assert.Empty(logged);
    }

    private sealed class UnansweredPolicy : IOutputPolicyGate
    {
        public TaskCompletionSource Asked { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public async Task<IReadOnlyList<Redaction.RedactionRule>> GetRedactionRulesAsync(
            PolicyContext context, CancellationToken cancellationToken = default)
        {
            Asked.TrySetResult();
            await Task.Delay(Timeout.InfiniteTimeSpan, cancellationToken);
            return [];
        }
    }

    /// <summary>Holding the lease grants input, not a way around the policy.</summary>
    [Fact]
    public async Task A_lease_holder_reads_the_screen_its_role_may_see()
    {
        foreach (var row in Rows(Corpus, "hijack_snapshot", 4))
        {
            await using var s = await StartAsync(RoleOutputPolicy.Of(row.GetProperty("policy")));
            using var http = s.Http(s.Token("alice", Text(row, "role")!));
            using var admin = s.Http(s.AdminToken);
            Assert.NotNull(s.Hub.Conn.CommitSnapshot(Worker, Terminal, Stored(row.GetProperty("stored"))));
            var lease = (await SendAsync(admin, "POST", $"/worker/{Worker}/hijack/acquire", "{}")).Body;

            var (_, body) = await SendAsync(http, "GET", $"/worker/{Worker}/hijack/{Text(lease, "hijack_id")}/snapshot");

            Assert.True(JsonElement.DeepEquals(row.GetProperty("snapshot"), body.GetProperty("snapshot")), body.GetRawText());
            Assert.Equal(Text(row, "prompt_id"), Text(body, "prompt_id"));

            var session = (await SendAsync(http, "GET", $"/api/sessions/{Worker}/snapshot")).Body;
            // How old it is and where it is from is said beside it.
            var screen = JsonSerializer.SerializeToElement(session.EnumerateObject()
                .Where(field => !field.Name.StartsWith("snapshot_", StringComparison.Ordinal)).ToDictionary(field => field.Name, field => field.Value));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("snapshot"), screen), session.GetRawText());
        }
    }

    [Fact]
    public async Task A_lease_on_a_session_without_a_screen_names_no_prompt()
    {
        await using var s = await StartAsync(RoleOutputPolicy.Hiding("admin"));
        using var http = s.Http(s.AdminToken);
        var lease = (await SendAsync(http, "POST", $"/worker/{Worker}/hijack/acquire", "{}")).Body;

        var (_, body) = await SendAsync(http, "GET", $"/worker/{Worker}/hijack/{Text(lease, "hijack_id")}/snapshot");

        Assert.Equal(JsonValueKind.Null, body.GetProperty("prompt_id").ValueKind);
        Assert.Equal(JsonValueKind.Null, (await SendAsync(http, "GET", $"/api/sessions/{Worker}/snapshot")).Body.ValueKind);
    }

    /// <summary>Replay every reader of the corpus one way; those with a pattern only where a pattern can be given.</summary>
    private static async Task ReplayAsync(bool patterns, Reader read)
    {
        var rows = Golden(Corpus, "event_readers").GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(6, rows.Count);
        foreach (var row in rows.Where(r => patterns || Text(r, "pattern") is null))
        {
            await using var s = await StartAsync(RoleOutputPolicy.Of(row.GetProperty("policy")));
            var seen = JsonSerializer.SerializeToElement(
                (await read(s, Text(row, "role")!, Text(row, "pattern"))).Select(e => new { type = e.GetProperty("type"), data = e.GetProperty("data") }));
            Assert.True(JsonElement.DeepEquals(row.GetProperty("seen"), seen), Text(row, "name") + ": " + seen.GetRawText());
        }
    }

    private static async Task<C100Server> StartAsync(IOutputPolicyGate? policy, Action<ServerConfig.UtermServerConfig>? configure = null)
    {
        var s = await C100Server.StartAsync(new C100Server.Options
        {
            Hub = hub => hub.OutputPolicyGate = policy,
            Configure = configure,
        });
        s.Hub.Conn.RegisterWorker(Worker, Terminal);
        s.Hub.Router.SetInputMode(Worker, "hijack");
        // The session's own shell has shown its banner; begin without it.
        var state = s.Hub.Registry.Get(Worker)!;
        state.Events.Clear();
        state.EventSeq = 0;
        state.LastSnapshot = null;
        return s;
    }

    private static PolicyContext Reads(string role) => PolicyContext.Of(Worker, "alice", [role], "output");

    private static Dictionary<string, object?> Stored(JsonElement frame) => ControlChannelCodec.JsonElementToDictionary(frame);

    private static void Publish(TermHub hub)
    {
        foreach (var published in Golden(Corpus, "event_readers").GetProperty("published").EnumerateArray())
        {
            var data = Stored(published.GetProperty("data"));
            if (Text(published, "type") == "snapshot")
            {
                Assert.NotNull(hub.Conn.CommitSnapshot(Worker, Terminal, data));
            }
            else
            {
                hub.AppendEventData(Worker, Text(published, "type")!, data);
            }
        }
    }

    private static string Query(string? pattern) => pattern is null ? "" : "&pattern=" + Uri.EscapeDataString(pattern);

    private static async Task SubscribedAsync(TermHub hub)
    {
        for (var i = 0; i < 1000 && hub.EventBus.SubscriberCount(Worker) != 1; i++) await Task.Delay(10);
        Assert.Equal(1, hub.EventBus.SubscriberCount(Worker));
    }

    private static async Task<IEnumerable<JsonElement>> StreamAsync(HttpClient http, string? pattern)
    {
        var text = await http.GetStringAsync($"/api/sessions/{Worker}/events/stream?x=1{Query(pattern)}");
        return text.Split('\n').Where(l => l.StartsWith("data: ", StringComparison.Ordinal))
            .Select(l => JsonDocument.Parse(l[6..]).RootElement)
            .Where(e => Text(e, "type") is not ("heartbeat" or "worker_disconnected"));
    }

    private static WebhookManager Webhooks(TermHub hub, Deliveries sent, List<string> logged) => new(
        allowLoopbackDestinations: true,
        delivery: new WebhookDeliveryOptions
        {
            EventBus = hub.EventBus,
            RetryDelays = [],
            Transport = sent,
            OnLog = (level, message) => logged.Add($"{level} {message}"),
        });

    /// <summary>A destination that keeps what it is sent.</summary>
    private sealed class Deliveries : HttpMessageHandler
    {
        private readonly BlockingCollection<JsonElement> _bodies = [];

        /// <summary>What is delivered before a last screen that every role and pattern of the corpus is shown.</summary>
        public List<JsonElement> UntilLast(TermHub hub)
        {
            const string last = "SECRET hidden";
            Assert.NotNull(hub.Conn.CommitSnapshot(Worker, Terminal, new Dictionary<string, object?> { ["screen"] = last }));
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            return _bodies.GetConsumingEnumerable(timeout.Token).TakeWhile(b =>
                !b.GetProperty("event").GetProperty("data").TryGetProperty("screen", out var screen)
                || screen.GetString() != last).ToList();
        }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            _bodies.Add(JsonDocument.Parse(await request.Content!.ReadAsStringAsync(cancellationToken)).RootElement);
            return new HttpResponseMessage(System.Net.HttpStatusCode.OK);
        }
    }
}
