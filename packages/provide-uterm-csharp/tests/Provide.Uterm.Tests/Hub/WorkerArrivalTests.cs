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
        Assert.Equal(WebSocketCloseStatus.NormalClosure, older.CloseStatus);
        Assert.Same(newer, s.Hub.Registry.Get("w")!.WorkerWs);
    }
}
