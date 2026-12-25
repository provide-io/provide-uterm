//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// Typing only at a certain prompt: the rules against testdata/rest_helpers_golden.json,
/// a copy of the TypeScript corpus that gen_rest_helpers_golden.py records from Python,
/// and the waiting and the route with the cases of the reference's own tests.
/// </summary>
public sealed class HijackGuardTests
{
    private const string File = "rest_helpers_golden.json";
    private const string Send = "/worker/demo/hijack/h1/send";

    private static Dictionary<string, object?>? Snapshot(JsonElement row) =>
        row.GetProperty("snapshot") is { ValueKind: JsonValueKind.Object } snapshot
            ? ControlChannelCodec.JsonElementToDictionary(snapshot)
            : null;

    [Fact]
    public void A_prompt_is_read_off_a_screen_as_in_the_reference()
    {
        foreach (var row in Rows(File, "prompt_ids", 10))
        {
            var snapshot = Snapshot(row);
            Assert.Equal(
                (Text(row, "name"), Text(row, "prompt_id")),
                (Text(row, "name"), snapshot is null ? null : MessageRouter.PromptId(snapshot)));
        }
    }

    [Fact]
    public void A_screen_satisfies_a_guard_as_in_the_reference()
    {
        foreach (var row in Rows(File, "matches", 19))
        {
            var pattern = PollingCoordinator.CompileGuard(Text(row, "expect_regex"));
            var matched = PollingCoordinator.Matches(Snapshot(row), Text(row, "expect_prompt_id"), pattern);
            Assert.Equal((Text(row, "name"), row.GetProperty("matched").GetBoolean()), (Text(row, "name"), matched));
        }
    }

    [Fact]
    public void A_guard_is_refused_as_in_the_reference()
    {
        foreach (var row in Rows(File, "compiles", 12))
        {
            var name = Text(row, "name");
            var compiled = default(Regex);
            var error = Record.Exception(() => compiled = PollingCoordinator.CompileGuard(Text(row, "pattern")));
            Assert.Equal((name, row.GetProperty("ok").GetBoolean()), (name, error is null));
            if (error is null)
            {
                Assert.Equal((name, row.GetProperty("is_none").GetBoolean()), (name, compiled is null));
                continue;
            }

            // What is wrong with a pattern that does not compile is told in this engine's words.
            var expected = Text(row, "message")!;
            if (Text(row, "kind") == "invalid") Assert.StartsWith("invalid expect_regex: ", error.Message);
            else Assert.Equal(expected, error.Message);
        }
    }

    [Fact]
    public void A_pattern_that_cannot_be_judged_in_time_does_not_match()
    {
        var slow = new Regex("^(a+)+$", RegexOptions.None, TimeSpan.FromMilliseconds(1));
        Assert.False(PollingCoordinator.Matches(new() { ["screen"] = new string('a', 60) + "!" }, null, slow));
    }

    /// <summary>A hub with a worker that counts how often it is asked for its screen.</summary>
    private static (TermHub Hub, ManualClock Clock, AskedWorker Worker) Waiting(Dictionary<string, object?>? screen)
    {
        var clock = new ManualClock();
        var hub = new TermHub(new TermHubConfig { Clock = clock });
        var worker = new AskedWorker();
        hub.Conn.RegisterWorker("w", worker);
        hub.Registry.Get("w")!.LastSnapshot = screen;
        return (hub, clock, worker);
    }

    private sealed class AskedWorker : IWorkerWs
    {
        public int Asked { get; private set; }

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            Asked += payload.Contains("snapshot_req", StringComparison.Ordinal) ? 1 : 0;
            return Task.CompletedTask;
        }
    }

    [Fact]
    public async Task Without_a_guard_the_screen_there_is_will_do()
    {
        var (hub, clock, worker) = Waiting(new() { ["screen"] = "ready" });
        var (reason, shown) = await hub.Polling.WaitForGuardAsync("w", "", null, 1000, 20, default);
        Assert.Equal((null, "ready", 1), (reason, shown!["screen"], worker.Asked));
        Assert.Empty(clock.Sleeps());

        Assert.Equal((null, null), await hub.Polling.WaitForGuardAsync("ghost", null, "", 1000, 20, default));
    }

    [Fact]
    public async Task A_pattern_that_is_none_is_refused_before_the_worker_is_asked()
    {
        var (hub, _, worker) = Waiting(null);
        var (reason, shown) = await hub.Polling.WaitForGuardAsync("w", null, "(unclosed", 1000, 20, default);
        Assert.StartsWith("invalid expect_regex", reason);
        Assert.Equal((null, 0), (shown, worker.Asked));
    }

    /// <summary>
    /// The clock moves on by a second for each look, so the timeout in seconds is the
    /// number of looks. The worker is asked again only if its screen has not changed.
    /// </summary>
    [Theory]
    [InlineData(0.5, 5_000, 20, 5, 0.02, 5)]
    [InlineData(0, 5_000, 1, 5, 0.02, 6)]
    [InlineData(7.0, 1, 50, 1, 0.05, 1)]
    [InlineData(null, 3_000, 50, 3, 0.05, 4)]
    [InlineData(1L, 2_000, 50, 2, 0.05, 2)]
    [InlineData(1, 2_000, 50, 2, 0.05, 2)]
    public async Task A_guard_is_waited_for_until_its_time_is_up(
        object? ts, int timeoutMs, int pollMs, int looks, double interval, int asked)
    {
        var (hub, clock, worker) = Waiting(new() { ["screen"] = "x", ["ts"] = ts });
        var (reason, shown) = await hub.Polling.WaitForGuardAsync("w", "never", null, timeoutMs, pollMs, default);
        Assert.Equal(("prompt_guard_not_satisfied", "x", asked), (reason, shown!["screen"], worker.Asked));
        Assert.Equal(Enumerable.Repeat(interval, looks), clock.Sleeps());
    }

    private static async Task<(C100Server Server, RecordingWorker Worker, HttpClient Http)> LeasedAsync()
    {
        var s = await C100Server.StartAsync();
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(C100Server.Session, worker);
        s.Hub.Registry.Get(C100Server.Session)!.HijackSession = new HijackSession
        {
            HijackId = "h1", Owner = "alice", AcquiredBy = "alice", LeaseExpiresAt = s.Hub.Clock.Monotonic() + 600,
        };
        return (s, worker, s.Http(s.AdminToken));
    }

    private static void Show(C100Server s, IWorkerWs worker, string screen, string promptId) =>
        Assert.NotNull(s.Hub.Router.CommitSnapshot(C100Server.Session, worker, new()
        {
            ["type"] = "snapshot",
            ["screen"] = screen,
            ["ts"] = s.Hub.Clock.Wall(),
            ["prompt_detected"] = new Dictionary<string, object?> { ["prompt_id"] = promptId },
        }));

    [Theory]
    [InlineData("""{"keys":"yes\n","expect_prompt_id":"never","timeout_ms":100}""", "prompt_guard_not_satisfied", "shell")]
    [InlineData("""{"keys":"yes\n","expect_regex":"^password:","timeout_ms":100}""", "prompt_guard_not_satisfied", "shell")]
    [InlineData("""{"keys":"yes\n","expect_prompt_id":"shell","expect_regex":"^password:","timeout_ms":100}""", "prompt_guard_not_satisfied", "shell")]
    [InlineData("""{"keys":"yes\n","expect_regex":"(a+)+"}""", "unsafe expect_regex: unsafe watch pattern: nested quantified groups are not allowed", null)]
    public async Task Keys_are_not_typed_at_another_prompt(string body, string error, string? prompt)
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        Show(s, worker, "$ ", "shell");
        var (status, answer) = await SendAsync(http, "POST", Send, body);
        Assert.Equal((409, error, prompt), (status, Text(answer, "error"), Text(answer, "current_prompt_id")));
        Assert.Empty(worker.Inputs);
    }

    [Fact]
    public async Task Keys_wait_for_their_prompt()
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        Show(s, worker, "$ ", "shell");
        var sending = SendAsync(http, "POST", Send, """
            {"keys":"yes\n","expect_prompt_id":"sure","expect_regex":"^REALLY","timeout_ms":30000,"poll_interval_ms":50}
            """);

        // It has looked at the screen when it asks for another. Nothing is typed until that comes.
        while (worker.Requests == 0) await Task.Delay(1);
        Assert.Empty(worker.Inputs);
        Show(s, worker, "rm\nreally? ", "sure");

        var (status, answer) = await sending;
        Assert.Equal((200, "yes\n", "sure"), (status, Text(answer, "sent"), Text(answer, "matched_prompt_id")));
        Assert.True(answer.GetProperty("lease_expires_at").GetDouble() > s.Hub.Clock.Wall());
        Assert.Equal("yes\n", Assert.Single(worker.Inputs));

        var typed = s.Hub.Router.GetRecentEvents(C100Server.Session, 100).Last(e => (string?)e["type"] == "hijack_send");
        var data = (Dictionary<string, object?>)typed["data"]!;
        Assert.Equal(("yes\n", "sure", "^REALLY"), (data["keys"], data["expect_prompt_id"], data["expect_regex"]));
    }

    [Fact]
    public async Task A_lease_that_ends_while_its_prompt_is_waited_for_types_nothing()
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        var sending = SendAsync(
            http, "POST", Send, """{"keys":"yes\n","expect_prompt_id":"sure","timeout_ms":30000,"poll_interval_ms":50}""");
        while (worker.Requests == 0) await Task.Delay(1);
        lock (s.Hub.SharedLock) s.Hub.Registry.Get(C100Server.Session)!.HijackSession = null;
        Show(s, worker, "sure? ", "sure");
        Assert.Equal(404, (await sending).Status);
        Assert.Empty(worker.Inputs);
    }

    [Theory]
    [InlineData("[]", "request body must be a JSON object")]
    [InlineData("{}", "keys must be a string")]
    [InlineData("""{"keys":7}""", "keys must be a string")]
    [InlineData("""{"keys":"a","expect_prompt_id":7}""", "expect_prompt_id must be a string")]
    [InlineData("""{"keys":"a","expect_regex":["x"]}""", "expect_regex must be a string")]
    [InlineData("""{"keys":"a","timeout_ms":99}""", "timeout_ms must be a whole number from 100 to 30000")]
    [InlineData("""{"keys":"a","timeout_ms":30001}""", "timeout_ms must be a whole number from 100 to 30000")]
    [InlineData("""{"keys":"a","timeout_ms":null}""", "timeout_ms must be a whole number from 100 to 30000")]
    [InlineData("""{"keys":"a","timeout_ms":100.5}""", "timeout_ms must be a whole number from 100 to 30000")]
    [InlineData("""{"keys":"a","poll_interval_ms":49}""", "poll_interval_ms must be a whole number from 50 to 5000")]
    [InlineData("""{"keys":"a","poll_interval_ms":"soon"}""", "poll_interval_ms must be a whole number from 50 to 5000")]
    [InlineData("""{"keys":"a","timeout_ms":100,"poll_interval_ms":"5000","expect_regex":null}""", null)]
    [InlineData("""{"keys":"a","timeout_ms":30000.0,"poll_interval_ms":50,"expect_prompt_id":""}""", null)]
    public async Task A_send_that_cannot_be_read_is_refused_and_types_nothing(string body, string? detail)
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        var (status, answer) = await SendAsync(http, "POST", Send, body);
        Assert.Equal((detail is null ? 200 : 422, detail), (status, Detail(answer)));
        Assert.Equal(detail is null ? 1 : 0, worker.Inputs.Count);
    }

    /// <summary>At most 200 characters, counted as the reference counts them, for the prompt and the pattern.</summary>
    [Theory]
    [InlineData("expect_prompt_id")]
    [InlineData("expect_regex")]
    public async Task A_guard_has_at_most_200_characters(string field)
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        foreach (var (length, status) in new[] { (200, 409), (201, 422) })
        {
            var guard = string.Concat(Enumerable.Repeat("\U0001F600", length));
            var body = JsonSerializer.Serialize(new Dictionary<string, object> { ["keys"] = "a", [field] = guard, ["timeout_ms"] = 100 });
            Assert.Equal((length, status), (length, (await SendAsync(http, "POST", Send, body)).Status));
        }

        Assert.Empty(worker.Inputs);
    }

    /// <summary>At most 10,000 characters are typed at once, whatever a browser may type.</summary>
    [Fact]
    public async Task A_send_has_at_most_10000_characters()
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        foreach (var (length, status) in new[] { (5_000, 200), (10_001, 422) })
        {
            var keys = string.Concat(Enumerable.Repeat("\U0001F600", length));
            var (answered, answer) = await SendAsync(http, "POST", Send, JsonSerializer.Serialize(new { keys }));
            Assert.Equal((length, status), (length, answered));
            if (status == 422) Assert.Equal("keys should have at most 10000 characters", Detail(answer));
        }

        Assert.Single(worker.Inputs);
    }

    /// <summary>The event of it tells the beginning of what was typed.</summary>
    [Theory]
    [InlineData(120, 120)]
    [InlineData(121, 120)]
    public async Task A_send_is_recorded_with_its_first_keys(int typed, int told)
    {
        var (s, _, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        Assert.Equal(200, (await SendAsync(http, "POST", Send, $$"""{"keys":"{{new string('a', typed)}}"}""")).Status);
        var data = (Dictionary<string, object?>)s.Hub.Router.GetRecentEvents(C100Server.Session, 100).Last()["data"]!;
        Assert.Equal(new string('a', told), data["keys"]);
    }
}
