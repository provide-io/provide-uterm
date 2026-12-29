//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Fanout;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// What the sender of a fan-out reads of the answers under an output policy, against
/// testdata/fanout_golden.json, a copy of the TypeScript corpus that
/// gen_fanout_golden.py records from Python.
/// </summary>
public sealed class FanoutOutputPolicyTests
{
    private sealed class Everybody : IFanoutAuthorizer
    {
        public bool IsGlobalAdmin(Principal principal) => true;

        public bool CanReadMember(Principal principal, string workerId) => true;
    }

    /// <summary>A worker that answers what it is typed with one output.</summary>
    private sealed class AnsweringWorker(TermHub hub, string id, string output) : RecordingWorker
    {
        public override async Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            await base.SendTextAsync(payload, cancellationToken);
            hub.AppendEventData(id, "term", new() { ["data"] = output });
        }
    }

    private static readonly Principal Bob = new() { SubjectId = "bob" };

    private static (Controller Controller, Group Group) Create(IOutputPolicyGate policy, IEnumerable<(string Id, string Output)> members)
    {
        var hub = new TermHub(new TermHubConfig { OutputPolicyGate = policy });
        var group = new Group { GroupId = "g1", Name = "g", QuiesceMs = 50 };
        foreach (var (id, output) in members)
        {
            hub.Conn.RegisterWorker(id, new AnsweringWorker(hub, id, output));
            group.WorkerIds.Add(id);
        }

        return (new Controller(UtermServer.FanoutHubFor(hub), new ControllerConfig { Authorizer = new Everybody() }), group);
    }

    [Fact]
    public async Task The_sender_reads_and_is_judged_by_what_the_policy_shows_it()
    {
        var golden = Golden("fanout_golden.json", "output_policy");
        var rule = golden.GetProperty("rule");
        var policy = new RoleOutputPolicy(new Dictionary<string, IReadOnlyList<RedactionRule>>
        {
            ["operator"] = [new RedactionRule(Text(rule, "pattern")!, Text(rule, "replacement")!)],
        });
        var cases = golden.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(7, cases.Count);
        foreach (var row in cases)
        {
            var (controller, group) = Create(policy, row.GetProperty("outputs").EnumerateObject().Select(one => (one.Name, one.Value.GetString()!)));
            var fields = row.GetProperty("group");
            group.Mode = Text(fields, "mode")!;
            group.StopOnFirstError = fields.TryGetProperty("stop_on_first_error", out _);
            if (fields.TryGetProperty("error_pattern", out var pattern)) group.ErrorPattern = pattern.GetString()!;
            if (fields.TryGetProperty("divergence_threshold", out var threshold)) group.DivergenceThreshold = threshold.GetDouble();
            controller.CreateGroup(group, Bob.Identity);

            var result = await controller.SendAsync("g1", "id\r", new Principal { SubjectId = "bob", Roles = StringSet.Of(Text(row, "role")!) });
            var said = JsonSerializer.SerializeToElement(new
            {
                divergent_sessions = result.DivergentSessions,
                failed_sessions = result.FailedSessions,
                results = result.Results.Select(one => new { worker_id = one.WorkerId, ok = one.Ok, output_delta = one.OutputDelta, divergent = one.Divergent }),
            });
            foreach (var part in said.EnumerateObject())
            {
                Assert.True(JsonElement.DeepEquals(row.GetProperty(part.Name), part.Value), $"{Text(row, "name")}: {part}");
            }
        }
    }

    /// <summary>Without rules nobody knows what to hide, so nothing is shown.</summary>
    [Fact]
    public async Task An_answer_that_no_rules_were_found_for_is_not_shown()
    {
        var (controller, group) = Create(new RoleOutputPolicy(new Dictionary<string, IReadOnlyList<RedactionRule>>()) { Fails = new InvalidOperationException("no rules") }, [("w1", "secret")]);
        controller.CreateGroup(group, Bob.Identity);
        var row = Assert.Single((await controller.SendAsync("g1", "id\r", Bob)).Results);
        Assert.Equal((false, null), (row.Ok, row.OutputDelta));
    }
}
