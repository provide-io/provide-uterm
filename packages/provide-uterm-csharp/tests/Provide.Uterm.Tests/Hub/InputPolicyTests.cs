//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// What a policy lets through of what is typed: under a REST lease, against
/// testdata/security_requests_golden.json, a copy of the TypeScript corpus that
/// gen_security_requests_golden.py records from Python; and in a browser.
/// </summary>
public sealed class InputPolicyTests
{
    private static string Fields(JsonElement body) => string.Join(' ', new[] { "ok", "status", "error", "sent" }
        .Where(k => body.TryGetProperty(k, out _)).Select(k => k + "=" + body.GetProperty(k).GetRawText()));

    private static HijackSession Lease(TermHub hub, string id) => hub.Registry.Get("demo")!.HijackSession = new HijackSession
    {
        HijackId = id, Owner = "alice", AcquiredBy = "alice", LeaseExpiresAt = hub.Clock.Monotonic() + 60,
    };

    private static async Task<(C100Server Server, RecordingWorker Worker, HttpClient Alice)> StartAsync(
        IInputPolicyGate gate, int maxChars = 0)
    {
        var s = await C100Server.StartAsync(new C100Server.Options
        {
            Hub = cfg => (cfg.PolicyGate, cfg.MaxInputChars, cfg.MaxBufferChars) = (gate, maxChars, maxChars),
        });
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker("demo", worker);
        Lease(s.Hub, "a1");
        return (s, worker, s.Http(s.Token("alice", "admin")));
    }

    private static Task<(int Status, JsonElement Body)> TypeAsync(HttpClient http, string keys, string id = "a1") =>
        SendAsync(http, "POST", $"/worker/demo/hijack/{id}/send", JsonSerializer.Serialize(new { keys }));

    [Fact]
    public async Task Input_under_a_rest_lease_goes_through_the_policy()
    {
        foreach (var row in Rows("security_requests_golden.json", "hijack_send_policy", 8))
        {
            var (s, worker, alice) = await StartAsync(new WordGate());
            await using var server = s;
            using var http = alice;
            using var admin = s.Http(s.AdminToken);
            var id = "a1";
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                var name = Text(row, "name") + ": " + step.GetRawText();
                var action = Text(step, "action");
                if (action == "send")
                {
                    var (status, body) = await TypeAsync(http, Text(step, "keys")!, id);
                    Assert.Equal((name, step.GetProperty("status").GetInt32()), (name, status));
                    Assert.Equal((name, Fields(step.GetProperty("answer"))), (name, Fields(body)));
                }
                else if (action == "retake")
                {
                    id = Lease(s.Hub, "a2").HijackId;
                }
                else
                {
                    var pending = Assert.Single(s.Hub.Approvals.PendingApprovals());
                    var (status, body) = await SendAsync(admin, "POST", $"/api/approvals/{pending.Id}/{action}");
                    Assert.Equal((name, step.GetProperty("delivered").GetBoolean()), (name, status == 200));
                    Assert.Equal(
                        (name, Text(step, "detail")),
                        (name, Detail(body)?.Replace("Approval delivery refused: ", "", StringComparison.Ordinal)));
                }

                Assert.Equal((name, Text(step, "typed")), (name, string.Concat(worker.Inputs)));
            }
        }
    }

    [Fact]
    public async Task Input_that_is_too_long_empty_or_sent_to_nobody_is_refused()
    {
        var (s, worker, http) = await StartAsync(new WordGate(), maxChars: 100);
        await using var server = s;
        Assert.Equal(400, (await TypeAsync(http, "")).Status);
        Assert.Equal((400, "keys too long: 101 > 100"), await ErrorAsync(TypeAsync(http, new string('a', 101))));
        Assert.Equal(202, (await TypeAsync(http, new string('a', 60))).Status);
        Assert.Equal((400, "Input too long."), await ErrorAsync(TypeAsync(http, new string('a', 60))));

        // The line that grew too long is gone, not kept.
        Assert.Equal(200, (await TypeAsync(http, "ls\n")).Status);
        Assert.Equal(["ls\n"], worker.Inputs);

        Assert.Equal(422, (await TypeAsync(http, "ls\n", "h9")).Status);
        Assert.Equal(404, (await TypeAsync(http, "ls\n", "a9")).Status);
        s.Hub.Registry.Get("demo")!.WorkerWs = null;
        Lease(s.Hub, "a1");
        Assert.Equal((409, "No worker connected for this session."), await ErrorAsync(TypeAsync(http, "ls\n")));

        static async Task<(int, string?)> ErrorAsync(Task<(int Status, JsonElement Body)> sent)
        {
            var (status, body) = await sent;
            return (status, Text(body, "error"));
        }
    }

    /// <summary>Does something to the lease while it decides.</summary>
    private sealed class MeddlingGate(string action, Action meddle) : IInputPolicyGate
    {
        public Task<PolicyDecision> InterceptInputAsync(string data, PolicyContext context, CancellationToken cancellationToken = default)
        {
            meddle();
            return Task.FromResult(new PolicyDecision { Action = action });
        }
    }

    [Theory]
    [InlineData(PolicyActions.Allow, "ls")]
    [InlineData(PolicyActions.Allow, "ls\n")]
    [InlineData(PolicyActions.Hold, "ls\n")]
    public async Task A_lease_lost_while_the_policy_decides_types_nothing(string action, string keys)
    {
        TermHub? hub = null;
        var (s, worker, http) = await StartAsync(new MeddlingGate(action, () => Lease(hub!, "a2")));
        await using var server = s;
        hub = s.Hub;
        Assert.Equal(404, (await TypeAsync(http, keys)).Status);
        Assert.Empty(worker.Inputs);
        Assert.Empty(s.Hub.Approvals.PendingApprovals());
    }

    [Fact]
    public async Task An_approval_id_is_not_used_twice_and_one_that_expires_frees_its_lease()
    {
        var clock = new ManualClock(1000);
        var s = await C100Server.StartAsync(new C100Server.Options
        {
            Clock = clock,
            Deps = (cfg, hub) => C100Server.Default(cfg, hub, clock: clock),
            Hub = cfg => cfg.PolicyGate = new WordGate { RequestId = "fixed" },
        });
        await using var server = s;
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker("demo", worker);
        Lease(s.Hub, "a1");
        using var http = s.Http(s.Token("alice", "admin"));

        Assert.Equal(202, (await TypeAsync(http, "sudo id\n")).Status);
        Assert.Equal(409, (await TypeAsync(http, "ls\n")).Status);
        clock.SetWall(1061);
        Assert.Empty(s.Hub.Approvals.PendingApprovals());
        Assert.Equal(200, (await TypeAsync(http, "ls\n")).Status);

        var (status, body) = await TypeAsync(http, "sudo id\n");
        Assert.Equal((409, "Approval request ID collision."), (status, Text(body, "error")));
        Assert.Equal(["ls\n"], worker.Inputs);
    }

    private static async Task<InputAdmission> TypeAsync(ApprovalHarness h, string text)
    {
        var (generation, allowed) = h.Hub.BrowserInputFence(ApprovalHarness.WorkerId, h.Browser);
        Assert.True(allowed);
        return await h.Hub.AdmitBrowserInputAsync(ApprovalHarness.WorkerId, h.Browser, text, generation, default);
    }

    private static List<string?> Errors(ApprovalHarness h) => h.Browser.Frames()
        .Where(f => f["type"]?.ToString() == "error").Select(f => f["message"]?.ToString()).ToList();

    [Fact]
    public async Task What_a_browser_types_is_judged_as_the_line_it_makes()
    {
        var h = ApprovalHarness.Create(new WordGate(), maxInputChars: 100, maxBufferChars: 100);
        var blocked = new InputAdmission(null, Blocked: true);
        foreach (var piece in new[] { "r", "m", " x" })
        {
            Assert.Equal(default, await TypeAsync(h, piece));
        }

        Assert.Empty(Errors(h));
        Assert.Equal(blocked, await TypeAsync(h, "\n"));
        Assert.Equal(blocked, await TypeAsync(h, "ls; rm x\r"));
        Assert.Equal(blocked, await TypeAsync(h, "rm"));
        Assert.Equal(new InputAdmission("ls; id\n"), await TypeAsync(h, "ls; id\n"));
        Assert.Equal(
            ["Command part blocked by policy: rm x\n", "Command part blocked by policy: rm x", "Command part blocked by policy: rm"],
            Errors(h));

        // A line too long to judge is dropped.
        Assert.Equal(default, await TypeAsync(h, new string('a', 60)));
        Assert.Equal(default, await TypeAsync(h, new string('a', 60)));
        Assert.Equal(new InputAdmission("\n"), await TypeAsync(h, "\n"));
    }

    [Fact]
    public async Task What_a_browser_typed_before_it_left_is_not_part_of_what_another_types()
    {
        var h = ApprovalHarness.Create(new WordGate());
        await TypeAsync(h, "r");
        h.Hub.ForgetBrowserInput(h.Browser);
        Assert.Equal(new InputAdmission("m\n"), await TypeAsync(h, "m\n"));
    }

    [Fact]
    public async Task A_browser_is_told_that_its_approval_cannot_be_asked_for()
    {
        var h = ApprovalHarness.Create(new WordGate { RequestId = "fixed" });
        Assert.Equal(new InputAdmission(null, Held: true), await TypeAsync(h, "sudo id\n"));
        Assert.Equal(new InputAdmission(null, Blocked: true), await TypeAsync(h, "sudo id\n"));
        Assert.Equal(["Approval request ID collision."], Errors(h));
    }

    [Fact]
    public async Task What_was_typed_while_a_command_waited_is_judged_before_it_is_replayed()
    {
        var h = ApprovalHarness.Create(new WordGate());
        Assert.True((await TypeAsync(h, "sudo a\n")).Held);
        h.Hub.HoldBrowserInput(h.Browser, "rm b\n");
        var first = Assert.Single(h.Hub.Approvals.PendingApprovals()).Id;
        Assert.Equal(
            ApprovalResolution.Resolved with { Detail = "replay_blocked" },
            await h.Hub.ResolveApprovalAsync(first, true, null, null));
        Assert.Equal(["sudo a\n"], h.Worker.Inputs);
        Assert.Equal(["Command part blocked by policy: rm b"], Errors(h).Select(e => e?.Trim()));
        Assert.False(h.Hub.IsBrowserParked(h.Browser));

        // One that needs an approval itself waits for it, and what follows waits with it.
        Assert.True((await TypeAsync(h, "sudo c\n")).Held);
        h.Hub.HoldBrowserInput(h.Browser, "sudo d\n");
        var second = Assert.Single(h.Hub.Approvals.PendingApprovals()).Id;
        Assert.Equal(
            ApprovalResolution.Resolved with { Detail = "replay_pending" },
            await h.Hub.ResolveApprovalAsync(second, true, null, null));
        Assert.True(h.Hub.IsBrowserParked(h.Browser));
        Assert.Equal("sudo d\n", Assert.Single(h.Hub.Approvals.PendingApprovals()).Command);
        Assert.Equal(["sudo a\n", "sudo c\n"], h.Worker.Inputs);
    }

    [Fact]
    public async Task A_browser_that_leaves_during_its_replay_does_not_cost_the_session_its_worker()
    {
        var h = ApprovalHarness.Create(new WordGate());
        Assert.True((await TypeAsync(h, "sudo a\n")).Held);
        h.Hub.HoldBrowserInput(h.Browser, "rm b\n");
        h.Browser.Gone = true;
        var id = Assert.Single(h.Hub.Approvals.PendingApprovals()).Id;
        Assert.Equal(
            ApprovalResolution.Resolved with { Detail = "replay_failed" }, await h.Hub.ResolveApprovalAsync(id, true, null, null));
        Assert.Equal(["sudo a\n"], h.Worker.Inputs);
        Assert.Same(h.Worker, h.Hub.Registry.Get(ApprovalHarness.WorkerId)!.WorkerWs);
    }

    /// <summary>As the reference's own tests of <c>CommandSplitter</c>.</summary>
    [Theory]
    [InlineData("", "")]
    [InlineData("ls", "ls")]
    [InlineData("a; b && c || d | e", "a,b,c,d,e")]
    [InlineData("a;;b ;", "a,b")]
    [InlineData("sleep 1 & b", "sleep 1 & b")]
    [InlineData("a &", "a &")]
    [InlineData("a |", "a")]
    [InlineData("echo 'a;b' \"c|d\" e", "echo 'a;b' \"c|d\" e")]
    [InlineData("echo \"it's\" ; b", "echo \"it's\",b")]
    [InlineData("echo a\\;b ; c", "echo a\\;b,c")]
    [InlineData("echo 'a\\' ; b", "echo 'a\\',b")]
    [InlineData("a\\", "a\\")]
    public void A_chain_is_split_where_a_shell_would(string command, string parts) =>
        Assert.Equal(parts, string.Join(',', CommandSplitter.Split(command)));

    /// <summary>A transport that closes while it takes what is typed has not typed it.</summary>
    [Fact]
    public async Task Input_that_ends_the_workers_connection_was_not_sent()
    {
        var hub = new TermHub();
        var worker = new ClosingWorker();
        hub.Conn.RegisterWorker("closing", worker);
        Assert.True((await hub.TryAcquireRestHijackAsync("closing", "alice", 60, "a1", hub.Clock.Monotonic())).Ok);
        worker.ClosesOnInput = true;

        Assert.False((await hub.Conn.SendRestInputAsync("closing", "a1", "ls")).Ok);
    }

    private sealed class ClosingWorker : IAbortableBrowserWs
    {
        public bool ClosesOnInput { get; set; }

        public bool IsActive { get; private set; } = true;

        public void Abort() => IsActive = false;

        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            if (ClosesOnInput) Abort();
            return Task.CompletedTask;
        }
    }
}
