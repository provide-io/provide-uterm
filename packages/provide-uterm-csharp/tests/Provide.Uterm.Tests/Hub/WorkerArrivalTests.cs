//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// Which of a worker's connections stands, against testdata/hub_connection_golden.json, a
/// copy of the TypeScript corpus that is recorded from Python.
/// </summary>
public sealed class WorkerArrivalTests
{
    [Fact]
    public async Task No_older_connection_displaces_a_newer_one()
    {
        foreach (var row in Rows("hub_connection_golden.json", "arrivals", 6))
        {
            var hub = new TermHub(new TermHubConfig());
            var connections = new Dictionary<string, RecordingWorker>();
            var refused = new List<string>();
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                var name = Text(step, "connection")!;
                connections.TryAdd(name, new RecordingWorker());
                if (Text(step, "action") == "end")
                {
                    await hub.Conn.ReconcileWorkerDisconnectAsync("w", connections[name]);
                    continue;
                }

                try
                {
                    Assert.True(await hub.Conn.RegisterWorkerAsync("w", connections[name], arrival: step.GetProperty("arrival").GetInt64()));
                }
                catch (WorkerReplacedException)
                {
                    refused.Add(name);
                }
            }

            Assert.Equal(row.GetProperty("refused").EnumerateArray().Select(one => one.GetString()), refused);
            Assert.Same(connections[Text(row, "stands")!], hub.Registry.Get("w")!.WorkerWs);
        }
    }

    [Fact]
    public async Task A_lease_outlives_the_connection_of_its_worker()
    {
        foreach (var row in Rows("hub_connection_golden.json", "registers", 8))
        {
            var clock = new ManualClock(0);
            clock.SetMonotonic(1000);
            var ended = 0;
            var hub = new TermHub(new TermHubConfig { Clock = clock, OnHijackChanged = (_, enabled, _) => ended += enabled ? 0 : 1 });
            var owner = new object();
            if (row.GetProperty("has_state").GetBoolean())
            {
                Assert.True(await hub.Conn.RegisterWorkerAsync("w", new RecordingWorker()));
                var before = hub.Registry.Get("w")!;
                if (row.GetProperty("rest_expiry") is { ValueKind: System.Text.Json.JsonValueKind.Number } expiry)
                {
                    before.HijackSession = new HijackSession { HijackId = "h", Owner = "me", LeaseExpiresAt = expiry.GetDouble() };
                }

                if (row.GetProperty("has_owner").GetBoolean()) (before.HijackOwner, before.HijackOwnerExpiresAt) = (owner, 1060);
            }

            var worker = new RecordingWorker();
            Assert.True(await hub.Conn.RegisterWorkerAsync("w", worker));
            var state = hub.Registry.Get("w")!;
            Assert.Equal(row.GetProperty("prev_was_hijacked").GetBoolean(), ended == 1);
            Assert.Equal(row.GetProperty("session_cleared").GetBoolean(), state.HijackSession is null);
            Assert.Equal(row.GetProperty("owner_cleared").GetBoolean(), state.HijackOwner is null);
            Assert.Same(worker, state.WorkerWs);
        }
    }

    [Theory]
    [InlineData("/ws/worker/w/term")]
    [InlineData("/tunnel/w")]
    public async Task Whoever_comes_too_late_is_told_goodbye(string path)
    {
        await using var s = await C100Server.StartAsync();
        var newer = new RecordingWorker();
        Assert.True(await s.Hub.Conn.RegisterWorkerAsync("w", newer, arrival: long.MaxValue));
        using var older = new ClientWebSocket();
        older.Options.SetRequestHeader("Authorization", "Bearer " + s.Config.Auth.WorkerBearerToken);
        await older.ConnectAsync(new Uri($"ws{s.BaseUrl[4..]}{path}"), CancellationToken.None);
        Assert.Null(await C100Server.NextMessageAsync(older));
        Assert.Equal((WebSocketCloseStatus)4409, older.CloseStatus);
        Assert.Equal("another connection of this worker took over", older.CloseStatusDescription);
        Assert.Same(newer, s.Hub.Registry.Get("w")!.WorkerWs);
    }
}
