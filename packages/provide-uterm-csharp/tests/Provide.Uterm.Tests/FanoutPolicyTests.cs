//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Fanout;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using Provide.Uterm.Tests.Server;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What a policy lets through of a fan-out, and what becomes of one it held, against
/// testdata/security_identity_golden.json, a copy of the TypeScript corpus that
/// gen_security_identity_golden.py records from Python.
/// </summary>
public sealed class FanoutPolicyTests
{
    private const string Command = "ls\n";

    /// <summary>A policy engine whose reason is part of the answer.</summary>
    private sealed class Gate : IFanoutPolicyGate
    {
        public PolicyDecision Decision { get; set; } = new() { Action = PolicyActions.Hold };

        public PolicyContext? Asked { get; private set; }

        public Task<PolicyDecision> InterceptFanoutAsync(
            string command, PolicyContext context, string? groupId, CancellationToken cancellationToken = default)
        {
            Assert.Equal("group:" + groupId, context.WorkerId);
            Asked = context;
            return Task.FromResult(Decision);
        }
    }

    private sealed class Authorizer : IFanoutAuthorizer
    {
        public bool Admin { get; set; } = true;

        public HashSet<string> Unreadable { get; } = [];

        public bool IsGlobalAdmin(Principal principal) => Admin;

        public bool CanReadMember(Principal principal, string workerId) => !Unreadable.Contains(workerId);
    }

    private sealed record Setup(TermHub Hub, Controller Controller, Gate Gate, Authorizer Authorizer, RecordingWorker Worker)
    {
        public Task<Result> SendAsync() => Controller.SendAsync("g1", Command, Alice, quiesceMs: 1, maxResponseMs: 200);

        public async Task<ApprovalResolution> ApproveAsync(string id) => await Hub.ResolveApprovalAsync(id, true, null, "bob");
    }

    private static readonly Principal Alice = new() { SubjectId = "alice", Roles = StringSet.Of("admin") };

    private static Setup Create(params string[] members)
    {
        var hub = new TermHub();
        var worker = new RecordingWorker();
        hub.Conn.RegisterWorker("w1", worker);
        var gate = new Gate();
        var authorizer = new Authorizer();
        var controller = new Controller(
            UtermServer.FanoutHubFor(hub), new ControllerConfig { Authorizer = authorizer, PolicyGate = gate });
        controller.CreateGroup(new Group { GroupId = "g1", Name = "g", WorkerIds = [.. members] }, Alice.Identity);
        return new Setup(hub, controller, gate, authorizer, worker);
    }

    [Fact]
    public async Task An_approved_fan_out_is_judged_again_before_it_is_sent()
    {
        foreach (var row in Rows("security_identity_golden.json", "fanout_release", 4))
        {
            var s = Create("w1");
            var held = await s.SendAsync();
            Assert.Null(held.Error);
            Assert.Empty(s.Worker.Inputs);
            var request = Assert.Single(s.Hub.Approvals.PendingApprovals());
            Assert.Equal((held.ApprovalId, "group:g1", "alice", "g1", true),
                (request.Id, request.WorkerId, request.SubmitterId, request.GroupId, request.IsFanout));

            var now = row.GetProperty("now");
            s.Gate.Decision = new PolicyDecision { Action = Text(now, "action")!, Reason = Text(now, "reason") };
            var resolution = await s.ApproveAsync(held.ApprovalId!);
            Assert.Equal(
                (row.GetProperty("delivered").GetBoolean(), Text(row, "detail"), Text(row, "typed")),
                (resolution.Delivered, resolution.Detail, string.Concat(s.Worker.Inputs)));
        }
    }

    /// <summary>A group has no events of its own, so the sessions it would type in say that a command waits.</summary>
    [Fact]
    public async Task A_held_fan_out_is_an_event_of_every_session_it_would_reach()
    {
        foreach (var recorded in Rows("security_identity_golden.json", "fanout_hold", 3))
        {
            var unreadable = recorded.GetProperty("unreadable").EnumerateArray().Select(member => member.GetString()!).ToList();
            var events = recorded.GetProperty("events").EnumerateObject().ToList();
            Assert.Equal(3, events.Count);
            var s = Create([.. events.Select(member => member.Name)]);
            foreach (var member in events) s.Hub.Conn.RegisterWorker(member.Name, s.Worker);
            s.Authorizer.Unreadable.UnionWith(unreadable);

            var held = await s.Controller.SendAsync("g1", Text(recorded, "command")!, Alice);
            foreach (var member in events)
            {
                var seen = s.Hub.Router.GetRecentEvents(member.Name, 10).Where(e => (string)e["type"]! == "terminal.fanout.hold").Select(e =>
                {
                    var data = Assert.IsType<Dictionary<string, object?>>(e["data"]);
                    Assert.True(data.Remove("request_id", out var id));
                    Assert.Equal(held.ApprovalId, id);
                    return new { data, type = e["type"] };
                }).ToList();
                Assert.True(
                    JsonElement.DeepEquals(member.Value, JsonSerializer.SerializeToElement(seen)), $"{member.Name}: {JsonSerializer.Serialize(seen)}");
            }

            Assert.Empty(s.Hub.Router.GetRecentEvents("group:g1", 10));
        }
    }

    /// <summary>The event shows the start of a long command, and no half of a character.</summary>
    [Theory]
    [InlineData("ab", 3, "ab")]
    [InlineData("\ud83d\udd11\ud83d\udd11b", 2, "\ud83d\udd11\ud83d\udd11")]
    [InlineData("ab", 0, "")]
    public void The_start_of_a_text_is_counted_in_code_points(string text, int count, string start) =>
        Assert.Equal(start, CodePoints.First(text, count));

    [Fact]
    public async Task A_policy_that_allows_is_asked_once_and_one_that_denies_says_why()
    {
        var s = Create("w1");
        s.Gate.Decision = PolicyDecision.Allow();
        Assert.True(Assert.Single((await s.SendAsync()).Results).Ok);
        Assert.Equal(("alice", "admin", "fanout_send"), (s.Gate.Asked!.ClientId, s.Gate.Asked.Role, s.Gate.Asked.Action));
        Assert.Equal(
            """[["group_id","g1"],["is_fanout",true],["session_tenant_ids",{"w1":null}]]""",
            JsonSerializer.Serialize(s.Gate.Asked.Metadata.OrderBy(m => m.Key).Select(m => new[] { m.Key, m.Value })));

        s.Gate.Decision = new PolicyDecision { Action = PolicyActions.Deny, Reason = "frozen" };
        var refused = await s.SendAsync();
        Assert.Equal(("frozen", null), (refused.Error, refused.ApprovalId));
        Assert.Equal([Command], s.Worker.Inputs);
    }

    [Fact]
    public async Task The_answer_to_an_approval_says_what_did_not_arrive()
    {
        // One member has no worker, then neither has.
        var s = Create("w1", "w2");
        var first = await s.SendAsync();
        Assert.Equal(
            ApprovalResolution.Resolved with { Detail = "fanout_partial_failure:w2" }, await s.ApproveAsync(first.ApprovalId!));

        var second = await s.SendAsync();
        s.Hub.Registry.Get("w1")!.WorkerWs = null;
        Assert.Equal(ApprovalResolution.Refused("fanout_delivery_failed:w1,w2"), await s.ApproveAsync(second.ApprovalId!));

        var empty = Create();
        Assert.Equal(
            ApprovalResolution.Refused("fanout_no_targets"), await empty.ApproveAsync((await empty.SendAsync()).ApprovalId!));
    }

    [Fact]
    public async Task A_sender_who_lost_their_rights_meanwhile_sends_nothing()
    {
        var s = Create("w1");
        var first = await s.SendAsync();
        s.Authorizer.Admin = false;
        Assert.Equal(
            ApprovalResolution.Refused("fanout_error:fanout requires a global admin principal"),
            await s.ApproveAsync(first.ApprovalId!));

        s.Authorizer.Admin = true;
        var second = await s.SendAsync();
        s.Authorizer.Unreadable.Add("w1");
        Assert.Equal(ApprovalResolution.Refused("fanout_delivery_failed:w1"), await s.ApproveAsync(second.ApprovalId!));

        var third = await s.SendAsync();
        s.Controller.DeleteGroup("g1", Alice.Identity);
        Assert.Equal(ApprovalResolution.Refused("fanout_error:fan-out group not found"), await s.ApproveAsync(third.ApprovalId!));
        Assert.Empty(s.Worker.Inputs);
    }

    [Fact]
    public async Task A_held_fan_out_that_is_rejected_is_not_sent()
    {
        var s = Create("w1");
        var held = await s.SendAsync();
        Assert.Equal(ApprovalResolution.Resolved, await s.Hub.ResolveApprovalAsync(held.ApprovalId!, false, null, "bob"));
        Assert.Equal(ApprovalResolution.NotPending, await s.ApproveAsync(held.ApprovalId!));
        Assert.Empty(s.Worker.Inputs);
    }

    /// <summary>A hub that sends to its workers and has nobody to ask for an approval.</summary>
    private sealed class HubWithoutApprovals : IFanoutHub
    {
        public Task<bool> SendWorkerAsync(string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default) =>
            throw new InvalidOperationException("nothing may be sent");

        public Task BroadcastAsync(string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default) =>
            throw new InvalidOperationException("nothing may be sent");
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_command_that_nobody_can_approve_is_refused(bool withHub)
    {
        var hub = withHub ? new HubWithoutApprovals() : null;
        var controller = new Controller(hub, new ControllerConfig { Authorizer = new Authorizer(), PolicyGate = new Gate() });
        controller.CreateGroup(new Group { GroupId = "g1", Name = "g", WorkerIds = ["w1"] }, Alice.Identity);
        Assert.Equal("fan-out approval store is unavailable", (await controller.SendAsync("g1", Command, Alice)).Error);
    }

    [Fact]
    public async Task The_server_answers_with_the_approval_and_with_what_became_of_it()
    {
        await using var policy = await PolicyServer.StartAsync("hold");
        await using var s = await C100Server.StartAsync(new C100Server.Options { Configure = policy.Govern });
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(C100Server.Session, worker);
        using var alice = s.Http(s.Token("alice", "admin"));
        using var bob = s.Http(s.Token("bob", "admin"));
        var (_, group) = await SendAsync(
            alice, "POST", "/api/fanout/groups", """{"name":"g","worker_ids":["demo","demo2"],"quiesce_ms":1}""");
        Assert.Equal("unknown fan-out session: demo2", Text(group, "error"));
        (_, group) = await SendAsync(alice, "POST", "/api/fanout/groups", """{"name":"g","worker_ids":["demo"],"quiesce_ms":1}""");
        var url = $"/api/fanout/groups/{Text(group, "group_id")}/send";

        var (_, held) = await SendAsync(alice, "POST", url, """{"data":"ls\n"}""");
        Assert.Equal((JsonValueKind.True, JsonValueKind.Null), (held.GetProperty("approval_required").ValueKind, held.GetProperty("error").ValueKind));
        policy.Decision = "deny";
        var (status, answer) = await SendAsync(bob, "POST", $"/api/approvals/{Text(held, "approval_id")}/approve");
        Assert.Equal((409, "Approval delivery refused: fanout_error:fixture_deny"), (status, Detail(answer)));

        var (_, denied) = await SendAsync(alice, "POST", url, """{"data":"ls\n"}""");
        Assert.Equal((JsonValueKind.False, "fixture_deny"), (denied.GetProperty("approval_required").ValueKind, Text(denied, "error")));
        Assert.Empty(worker.Inputs);
    }

    /// <summary>A window of 0 is none, not the one that is used when none is given; and the longest there is, is one.</summary>
    [Theory]
    [InlineData("0", "10000", """{"data":"ls\n"}""")]
    [InlineData("10000", "10000", """{"data":"ls\n","quiesce_ms":0}""")]
    [InlineData("10000", "10000", """{"data":"ls\n","max_response_ms":0}""")]
    [InlineData("10000", "0", """{"data":"ls\n"}""")]
    [InlineData("600000", "1", """{"data":"ls\n"}""")]
    [InlineData("1", "600000", """{"data":"ls\n"}""")]
    [InlineData("10000", "10000", """{"data":"ls\n","quiesce_ms":1,"max_response_ms":600000}""")]
    [InlineData("10000", "10000", """{"data":"ls\n","quiesce_ms":600000,"max_response_ms":1}""")]
    public async Task A_send_waits_as_long_as_it_is_told(string quiesce, string most, string send)
    {
        await using var s = await C100Server.StartAsync();
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(C100Server.Session, worker);
        using var http = s.Http(s.Token("alice", "admin"));
        var (_, group) = await SendAsync(
            http, "POST", "/api/fanout/groups", $$"""{"name":"g","worker_ids":["demo"],"quiesce_ms":{{quiesce}},"max_response_ms":{{most}}}""");
        var (status, answer) = await SendAsync(http, "POST", $"/api/fanout/groups/{Text(group, "group_id")}/send", send).WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(200, status);
        Assert.Equal(C100Server.Session, Text(Assert.Single(answer.GetProperty("results").EnumerateArray()), "worker_id"));
        Assert.Single(worker.Inputs);
    }

    /// <summary>The same by a browser's socket: the frame is no way around what the route demands.</summary>
    [Fact]
    public async Task A_browser_sends_to_a_group_as_the_route_does()
    {
        await using var policy = await PolicyServer.StartAsync("allow");
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Configure = policy.Govern, Hub = hub => hub.BrowserControlRateLimitPerSec = 1000,
        });
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(C100Server.Session, worker);
        using var http = s.Http(s.Token("alice", "admin"));
        var (_, group) = await SendAsync(http, "POST", "/api/fanout/groups", """{"name":"g","worker_ids":["demo"],"quiesce_ms":1,"max_response_ms":200}""");
        var id = Text(group, "group_id")!;

        // What the socket answers to one frame, or null for nothing.
        static async Task<JsonElement?> AskAsync(ClientWebSocket socket, object frame)
        {
            var fields = JsonSerializer.Deserialize<Dictionary<string, object?>>(JsonSerializer.Serialize(frame))!;
            foreach (var one in new[] { fields, new() { ["type"] = "ping" } })
            {
                await socket.SendAsync(
                    Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(one)), WebSocketMessageType.Text, true, CancellationToken.None);
            }

            JsonElement? answer = null;
            while (await C100Server.NextMessageAsync(socket) is { } message)
            {
                var control = new ControlFrameDecoder().Feed(message).OfType<ControlChunk>().Single().Control;
                var said = JsonSerializer.SerializeToElement(control);
                if (Text(said, "type") == "pong") return answer;
                if (Text(said, "type") is "error" or "fanout_result") answer = said;
            }

            return answer;
        }

        var send = new { type = "fanout_send", group_id = id, data = "ls\n" };
        foreach (var token in new[] { s.Token("alice", "operator"), s.TokenWith("alice", null, ["admin"], null, adminSessionScope: "demo") })
        {
            using var lesser = await s.BrowserAsync(token);
            Assert.Equal("global admin role required", Text((await AskAsync(lesser, send))!.Value, "message"));
        }

        using (var other = await s.BrowserAsync(s.Token("bob", "admin"))) Assert.Null(await AskAsync(other, send));
        Assert.Empty(policy.Questions);
        Assert.Empty(worker.Inputs);

        using var alice = await s.BrowserAsync(s.Token("alice", "admin"));
        foreach (var (wrong, refusal) in new (object, string)[]
                 {
                     (new { type = "fanout_send", group_id = 5, data = 5 }, "group_id must be a string"),
                     (new { type = "fanout_send", group_id = (string?)null, data = "ls" }, "group_id must be a string"),
                     (new { type = "fanout_send", group_id = id, data = new[] { "ls" } }, "data must be a string"),
                     (new { type = "fanout_send", group_id = "no-such-group", data = (string?)null }, "data must be a string"),
                 })
        {
            Assert.Equal(refusal, Text((await AskAsync(alice, wrong))!.Value, "message"));
        }

        Assert.Empty(policy.Questions);
        Assert.Empty(worker.Inputs);

        Assert.Null(await AskAsync(alice, new { type = "fanout_send" }));
        var sent = (await AskAsync(alice, send))!.Value;
        Assert.Equal(("fanout_result", id, "ls\n"), (Text(sent, "type"), Text(sent, "group_id"), Text(sent, "command")));
        Assert.Equal("demo", Text(Assert.Single(sent.GetProperty("results").EnumerateArray()), "worker_id"));
        Assert.Equal(["ls\n"], worker.Inputs);
        Assert.Single(policy.Questions);

        policy.Decision = "hold";
        var held = (await AskAsync(alice, send))!.Value;
        Assert.True(held.GetProperty("approval_required").GetBoolean());
        Assert.Equal(Text(held, "approval_id"), Assert.Single(s.Hub.Approvals.PendingApprovals()).Id);
        policy.Decision = "deny";
        Assert.Equal("fixture_deny", Text((await AskAsync(alice, send))!.Value, "error"));
        Assert.Equal(["ls\n"], worker.Inputs);

        // Who lost the right to a member since is sent nothing of it.
        policy.Decision = "allow";
        s.Deps.Registry.Delete("demo");
        var gone = (await AskAsync(alice, send))!.Value;
        Assert.Equal(["demo"], gone.GetProperty("failed_sessions").EnumerateArray().Select(one => one.GetString()));
        Assert.Equal(["ls\n"], worker.Inputs);
    }

    /// <summary>A send by a socket is in the audit log like one by the route.</summary>
    [Fact]
    public async Task A_send_by_a_socket_is_recorded()
    {
        var recorded = Golden("fanout_routes_golden.json", "audit_over_socket");
        var records = new List<IReadOnlyDictionary<string, object?>>();
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Configure = config => config.Sessions[^1].TenantId = "acme",
            Deps = (config, hub) => C100Server.Default(config, hub, audit: new() { OnAction = records.Add }),
        });
        var who = Text(recorded.GetProperty("records")[0], "principal")!;
        var token = s.TokenFor(who, Text(recorded.GetProperty("records")[0], "tenant_id"), "admin");
        using var http = s.Http(token);
        var (_, group) = await SendAsync(http, "POST", "/api/fanout/groups", """{"name":"g","worker_ids":["demo"],"quiesce_ms":1,"max_response_ms":200}""");
        var id = Text(group, "group_id")!;
        records.Clear();
        using var socket = await s.BrowserAsync(token);
        var frame = new Dictionary<string, object?> { ["type"] = "fanout_send", ["group_id"] = id, ["data"] = Text(recorded, "data") };
        await socket.SendAsync(
            Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(frame)), WebSocketMessageType.Text, true, CancellationToken.None);
        Dictionary<string, object?>? answer = null;
        while (answer is null)
        {
            answer = new ControlFrameDecoder().Feed((await C100Server.NextMessageAsync(socket))!).OfType<ControlChunk>()
                .Select(one => one.Control).FirstOrDefault(one => one["type"] is "fanout_result");
        }

        var seen = JsonSerializer.Serialize(records.Select(record => new { detail = record["detail"], @event = record["action"], principal = record["principal"], tenant_id = record["tenant_id"] }))
            .Replace(id, "g-long", StringComparison.Ordinal).Replace((string)answer["send_id"]!, "send-1", StringComparison.Ordinal);
        Assert.True(JsonElement.DeepEquals(recorded.GetProperty("records"), JsonElement.Parse(seen)), seen);
    }
}
