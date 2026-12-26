//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The response limit is a member's time to answer. It starts when the member has
// accepted its input, so neither the member's own delivery nor another member is in it.

using System.Collections.Concurrent;
using Provide.Uterm.Fanout;

namespace Provide.Uterm.Tests;

public sealed partial class FanoutExecutionTests
{
    /// <summary>Members accept their input when they are let, and answer as they accept it.</summary>
    private sealed class GatedHub(params string[] slow) : IFanoutHub
    {
        private readonly TaskCompletionSource _gate = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly ConcurrentDictionary<string, EventSubscription> _subscriptions = new();
        public ConcurrentQueue<string> Accepted { get; } = new();

        public void Open() => _gate.TrySetResult();

        public async Task<bool> SendWorkerAsync(
            string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default)
        {
            if (slow.Contains(workerId)) await _gate.Task.WaitAsync(ct);
            _subscriptions[workerId].Enqueue(new FanoutOutputEvent("term", "from " + workerId));
            Accepted.Enqueue(workerId);
            return true;
        }

        public Task BroadcastAsync(string workerId, IReadOnlyDictionary<string, object?> msg, CancellationToken ct = default) =>
            Task.CompletedTask;

        public IFanoutOutputSubscription SubscribeOutput(string workerId) =>
            _subscriptions[workerId] = new EventSubscription(workerId, []);
    }

    [Theory]
    [InlineData("parallel")]
    [InlineData("sequential")]
    public async Task A_Worker_Slower_To_Accept_Than_The_Limit_Is_Delivered_To_And_Collected_From(string mode)
    {
        const int limitMs = 100;
        var hub = new GatedHub("w1", "w2");
        var controller = NewController(hub, mode, ["w1", "w2"]);

        var pending = controller.SendAsync("g", "id", Admin("alice"), 1, limitMs);
        await Task.Delay(3 * limitMs);
        Assert.False(pending.IsCompleted);
        hub.Open();
        var result = await pending.WaitAsync(TimeSpan.FromSeconds(30));

        Assert.Equal(["w1", "w2"], hub.Accepted.Order());
        Assert.Empty(result.FailedSessions);
        Assert.Equal(["from w1", "from w2"], result.Results.Select(row => row.OutputDelta));
    }

    [Fact]
    public async Task A_Member_Is_Collected_From_Though_Another_Never_Accepts()
    {
        var hub = new GatedHub("w2");
        var controller = NewController(hub, "parallel", ["w1", "w2"], acceptanceTimeoutMs: 300);

        var result = await controller.SendAsync("g", "id", Admin("alice"), 1, 100).WaitAsync(TimeSpan.FromSeconds(30));

        Assert.Equal(["w2"], result.FailedSessions);
        Assert.Equal(["from w1", null], result.Results.Select(row => row.OutputDelta));
    }

    /// <summary>However long an output is, all of it is searched; where a piece of it ends is not where it ends.</summary>
    [Theory]
    [InlineData("ERR", "w2")]
    [InlineData(@"ERR\.*$", "w2")]
    [InlineData("ERR$", "")]
    public async Task An_Error_Deep_In_A_Long_Output_Stops_The_Members_After_It(string pattern, string failed)
    {
        var output = new string('.', 8189) + "ERR" + new string('.', 4000);
        var hub = new EventHub(new Dictionary<string, string> { ["w1"] = output, ["w2"] = "ok" });
        var controller = NewController(hub, "sequential", ["w1", "w2"], stopOnError: true, errorPattern: pattern);

        var result = await controller.SendAsync("g", "id", Admin("alice"), 1, 100).WaitAsync(TimeSpan.FromSeconds(30));

        Assert.Equal(failed, string.Join(' ', result.FailedSessions));
    }

    [Fact]
    public void A_Pattern_That_May_Take_Too_Long_Is_Refused_With_Its_Group() =>
        Assert.Equal("unsafe expect_regex: may take too long", Assert.Throws<FanoutGroupRejectedException>(
            () => NewController(new EventHub(new Dictionary<string, string>()), "sequential", ["w1"], stopOnError: true, errorPattern: "^(a+)+$")).Message);
}
