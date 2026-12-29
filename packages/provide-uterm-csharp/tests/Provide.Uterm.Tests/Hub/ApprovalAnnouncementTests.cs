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
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// Who is told what about a held command, against testdata/security_identity_golden.json,
/// a copy of the TypeScript corpus that is recorded from Python.
/// </summary>
public sealed class ApprovalAnnouncementTests
{
    private const string Corpus = "security_identity_golden.json";

    private static readonly (string Who, string Role)[] Everybody =
    [
        ("admin", "admin"), ("tenant_admin", "admin"), ("outsider", "viewer"), ("session_admin", "admin"), ("operator", "operator"), ("viewer", "viewer"),
    ];

    /// <summary>Somebody of another tenant, whom a public session lets watch.</summary>
    private sealed class Outsider : RecordingBrowser, IPolicySubject
    {
        public string SubjectId => "alice";
        public string? TenantId => "globex";
        public IReadOnlyList<string> Roles => ["admin"];
        public bool OnlyWatches => true;
    }

    private sealed class Holding : IFanoutPolicyGate
    {
        public PolicyDecision Decision { get; set; } = new() { Action = PolicyActions.Hold };

        public Task<PolicyDecision> InterceptFanoutAsync(
            string command, PolicyContext context, string? groupId, CancellationToken cancellationToken = default) => Task.FromResult(Decision);
    }

    private sealed class Reader : IFanoutAuthorizer
    {
        public bool IsGlobalAdmin(Principal principal) => true;

        public bool CanReadMember(Principal principal, string workerId) => workerId != "secret";
    }

    /// <summary>One browser of each kind in a session, of which only the first two may decide.</summary>
    private static Dictionary<string, RecordingBrowser> Watch(TermHub hub, string workerId)
    {
        var browsers = Everybody.ToDictionary(one => one.Who, one => one.Who == "outsider" ? new Outsider() : new RecordingBrowser());
        foreach (var (who, role) in Everybody) hub.Conn.RegisterBrowser(workerId, browsers[who], role);
        var decides = hub.DecidesApproval;
        hub.DecidesApproval = (browser, role, request) =>
            (role == "admin" && (ReferenceEquals(browser, browsers["admin"]) || ReferenceEquals(browser, browsers["tenant_admin"])))
            || decides(browser, role, request);
        return browsers;
    }

    /// <summary>What a browser was sent about approvals, as the corpus writes it.</summary>
    private static List<Dictionary<string, object?>> Told(RecordingBrowser browser, string requestId) =>
        [.. browser.Frames().Where(frame => ((string)frame["type"]!).StartsWith("approval_", StringComparison.Ordinal)).Select(frame =>
        {
            Assert.Equal(requestId, frame["request_id"]);
            frame.Remove("expires_at");
            frame.Remove("ts");
            return new Dictionary<string, object?>(frame) { ["request_id"] = "<id>" };
        })];

    private static void AssertSame(string what, JsonElement expected, object actual)
    {
        var seen = JsonSerializer.SerializeToElement(actual);
        Assert.True(JsonElement.DeepEquals(expected, seen), $"{what}\nexpected {expected}\nactual   {seen}");
    }

    [Fact]
    public async Task What_became_of_a_held_fan_out_is_told_in_its_sessions()
    {
        foreach (var row in Rows(Corpus, "fanout_outcomes", 4))
        {
            var clock = new ManualClock(5000);
            var hub = new TermHub(new TermHubConfig { Clock = clock });
            string[] members = ["w1", "w2", "secret"];
            var browsers = members.ToDictionary(id => id, id =>
            {
                // Only the first has a worker that takes the command.
                hub.Conn.RegisterWorker(id, id == "w1" ? new RecordingWorker() : new Unreachable());
                return Watch(hub, id);
            });
            var gate = new Holding();
            var controller = new Controller(
                UtermServer.FanoutHubFor(hub), new ControllerConfig { Authorizer = new Reader(), PolicyGate = gate });
            var alice = new Principal { SubjectId = "alice", Roles = StringSet.Of("admin") };
            controller.CreateGroup(new Group { GroupId = "g1", Name = "g", WorkerIds = [.. members] }, alice.Identity);
            var held = (await controller.SendAsync("g1", Text(row, "command")!, alice, quiesceMs: 1, maxResponseMs: 200)).ApprovalId!;

            if (Text(row, "decision") == "expire")
            {
                clock.SetWall(clock.Wall() + 301);
                hub.Approvals.CleanupExpired();
            }
            else
            {
                var now = row.GetProperty("now");
                gate.Decision = new PolicyDecision { Action = Text(now, "action")!, Reason = Text(now, "reason") };
                await hub.ResolveApprovalAsync(held, Text(row, "decision") == "approve", null, "bob");
            }

            foreach (var member in row.GetProperty("approvals").EnumerateObject())
            {
                foreach (var (who, _) in Everybody)
                {
                    AssertSame($"{Text(row, "decision")} {member.Name} {who}", member.Value.GetProperty(who), Told(browsers[member.Name][who], held));
                }

                AssertSame($"{Text(row, "decision")} {member.Name} events", member.Value.GetProperty("events"), hub.Router.GetRecentEvents(member.Name, 10)
                    .Where(e => (string)e["type"]! == "approval_resolved")
                    .Select(e => new { type = e["type"], data = new Dictionary<string, object?>((Dictionary<string, object?>)e["data"]!) { ["request_id"] = "<id>" } }));
            }
        }
    }

    private sealed class Unreachable : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.FromException(new IOException("gone"));
    }

    [Fact]
    public async Task What_somebody_typed_is_shown_whole_only_to_those_who_may_decide()
    {
        var typed = Golden(Corpus, "approvals_shown").GetProperty("typed");
        var command = Text(typed, "command")!;
        foreach (var overRest in new[] { false, true })
        {
            var h = ApprovalHarness.Create(new HoldGate());
            var browsers = Watch(h.Hub, ApprovalHarness.WorkerId);
            string id;
            if (overRest)
            {
                var request = new ApprovalRequest { Id = "r1", WorkerId = ApprovalHarness.WorkerId, SubmitterId = "alice", Command = command, ExpiresAt = 9000 };
                Assert.True(h.Hub.Approvals.Add(request));
                await h.Hub.AnnounceHoldAsync(request, CancellationToken.None);
                id = request.Id;
            }
            else
            {
                id = await h.ParkIdAsync(command);
            }

            await h.Hub.ResolveApprovalAsync(id, false, Text(typed, "reason"), "bob");
            foreach (var row in typed.GetProperty("cases").EnumerateArray())
            {
                var browser = browsers[Text(row, "who")!];
                AssertSame(Text(row, "who")!, row.GetProperty("shown"), Told(browser, id).Where(f => (string)f["type"]! == "approval_pending").Select(f => f["command"]));
                Assert.Equal(Text(row, "terminal"), browser.Frame("term")?["data"] ?? "");
            }
        }
    }

    /// <summary>Who comes later is shown what waits, if they may decide about it, and only that.</summary>
    [Fact]
    public async Task Whoever_connects_later_is_shown_what_waits_for_them()
    {
        var shown = Golden(Corpus, "approvals_shown");
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Configure = cfg => cfg.Sessions = [.. shown.GetProperty("tenants").EnumerateObject().Select(one =>
                new SessionDefinition { SessionId = one.Name, Visibility = "public", TenantId = one.Value.GetString() })],
        });
        var now = new RealClock().Wall();
        foreach (var row in shown.GetProperty("held").EnumerateArray())
        {
            var (id, status) = (Text(row, "id")!, Text(row, "status"));
            string[] members = [.. row.GetProperty("worker_ids").EnumerateArray().Select(one => one.GetString()!)];
            Assert.True(s.Hub.Approvals.Add(new ApprovalRequest
            {
                Id = id, WorkerId = Text(row, "worker_id")!, WorkerIds = members, IsFanout = members.Length > 0,
                SubmitterId = "bob", Command = $"echo {id}\n", CreatedAt = now, ExpiresAt = status == "timeout" ? now - 1 : now + 60,
            }));
            if (status == "rejected") s.Hub.Approvals.Resolve(id, ApprovalStatus.Rejected);
        }

        var tokens = new Dictionary<string, string>
        {
            ["admin"] = s.Token("alice", "admin"),
            ["tenant_admin"] = s.TokenFor("erin", "acme", "admin"),
            ["outsider"] = s.TokenFor("frank", "globex", "admin"),
            ["session_admin"] = s.TokenWith("guest", "acme", ["admin"], null, adminSessionScope: "w1"),
            ["operator"] = s.TokenFor("carol", "acme", "operator"),
            ["viewer"] = s.TokenFor("dave", "acme", "viewer"),
        };
        foreach (var row in shown.GetProperty("later").EnumerateArray())
        {
            using var browser = await s.BrowserAsync(tokens[Text(row, "who")!], "w1");
            // It is answered after all that a connection starts with.
            await browser.SendAsync(
                Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "ping" })),
                WebSocketMessageType.Text, true, CancellationToken.None);
            var frames = new List<Dictionary<string, object?>>();
            while (frames.Count == 0 || (string)frames[^1]["type"]! != "pong")
            {
                frames.AddRange(new ControlFrameDecoder().Feed((await C100Server.NextMessageAsync(browser))!).OfType<ControlChunk>().Select(one => one.Control));
            }

            AssertSame(Text(row, "who")!, row.GetProperty("shown"), frames.Where(frame => (string)frame["type"]! == "approval_pending").Select(frame =>
            {
                Assert.True(frame.Remove("expires_at"));
                return frame;
            }).OrderBy(frame => (string)frame["request_id"]! == "own" ? 0 : 1));
        }
    }

    /// <summary>What was typed is an event without its secrets, by whichever way it came.</summary>
    [Fact]
    public async Task What_is_typed_is_an_event_without_its_secrets()
    {
        foreach (var row in Rows(Corpus, "typed_events", 4))
        {
            await using var s = await C100Server.StartAsync();
            var worker = new RecordingWorker();
            Assert.True(s.Hub.Conn.RegisterWorker(C100Server.Session, worker));
            s.Hub.Registry.Get(C100Server.Session)!.InputMode = "open";
            var keys = Text(row, "keys")!;
            using (var browser = await s.BrowserAsync(s.AdminToken))
            {
                await browser.SendAsync(Encoding.UTF8.GetBytes(keys), WebSocketMessageType.Text, true, CancellationToken.None);
                while (Keys("input_send") is null) await Task.Delay(5);
            }

            s.Hub.Registry.Get(C100Server.Session)!.InputMode = "hijack";
            using var http = s.Http(s.AdminToken);
            var (_, lease) = await SendAsync(http, "POST", $"/worker/{C100Server.Session}/hijack/acquire", "{}");
            var (status, _) = await SendAsync(
                http, "POST", $"/worker/{C100Server.Session}/hijack/{Text(lease, "hijack_id")}/send", JsonSerializer.Serialize(new { keys }));
            Assert.Equal(200, status);
            Assert.Equal([keys, keys], worker.Inputs);
            Assert.Equal((Text(row, "input_send"), Text(row, "hijack_send")), (Keys("input_send"), Keys("hijack_send")));

            string? Keys(string type) => s.Hub.Router.GetRecentEvents(C100Server.Session, 50).Where(e => (string)e["type"]! == type)
                .Select(e => (string?)((Dictionary<string, object?>)e["data"]!)["keys"]).SingleOrDefault();
        }
    }

    /// <summary>What a browser typed while it waited is typed once its command is approved, and is an event too.</summary>
    [Fact]
    public async Task What_was_typed_meanwhile_is_an_event_once_it_is_sent()
    {
        var h = ApprovalHarness.Create(new WordGate());
        var id = await h.ParkIdAsync("sudo ls\n");
        Assert.False(h.Hub.HoldBrowserInput(h.Browser, "id --password=hunter2\n"));
        await h.Hub.ResolveApprovalAsync(id, true, null, "bob");
        Assert.Equal(["sudo ls\n", "id --password=hunter2\n"], h.Worker.Inputs);
        var typed = Assert.Single(h.Hub.Router.GetRecentEvents(ApprovalHarness.WorkerId, 10), e => (string)e["type"]! == "input_send");
        Assert.Equal("id --[PASSWORD_REDACTED]\n", ((Dictionary<string, object?>)typed["data"]!)["keys"]);
    }
}
