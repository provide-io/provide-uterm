//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;
using Provide.Uterm.TunnelClient;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

public sealed class TunnelShareScreenTests
{
    private sealed class Agent : IWorkerWs
    {
        public bool IsTunnel => true;
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    [Fact]
    public async Task Late_joiners_see_only_the_current_terminal_connection()
    {
        const string file = "sharescreen_golden.json";
        Assert.Equal(32768, Golden(file, "limit").GetInt32());
        await using var world = await C100Server.StartAsync(new() { Start = false });
        var hub = world.Hub;
        var index = 0;
        foreach (var row in Rows(file, "cases", 4))
        {
            var id = $"shared-{++index}";
            var worker = new Agent();
            var text = new TunnelText();
            Assert.True(await hub.Conn.RegisterWorkerAsync(id, worker));
            foreach (var step in row.GetProperty("steps").EnumerateArray())
            {
                var before = hub.Registry.Get(id)!.EventSeq;
                if (step.TryGetProperty("output", out var data))
                {
                    var output = string.Concat(Enumerable.Repeat(data.GetString(), step.TryGetProperty("repeat", out var n) ? n.GetInt32() : 1));
                    var frame = TunnelCodec.DecodeFrame(TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, Encoding.UTF8.GetBytes(output)));
                    Assert.True(await world.Server.ProcessTunnelFrameAsync(id, worker, frame, text));
                    Assert.Equal(before + (output.Length == 0 ? 0 : 1), hub.Registry.Get(id)!.EventSeq);
                }
                else if (step.TryGetProperty("snapshot", out var screen))
                {
                    var frame = TunnelCodec.DecodeFrame(TunnelCodec.EncodeControl(new Dictionary<string, object?>() { ["type"] = "snapshot", ["screen"] = screen.GetString() }));
                    Assert.True(await world.Server.ProcessTunnelFrameAsync(id, worker, frame, text));
                }
                else if (step.TryGetProperty("replace", out _))
                {
                    var prior = worker;
                    worker = new Agent();
                    text = new TunnelText();
                    Assert.True(await hub.Conn.RegisterWorkerAsync(id, worker));
                    Assert.False(hub.Conn.TryAppendWorkerEvent(id, prior, "term", new() { ["data"] = "stale" }));
                }
                else hub.Conn.DeregisterWorker(id, worker);
                Assert.Equal(Text(step, "screen"), hub.Router.GetLastSnapshot(id)?.GetValueOrDefault("screen") as string);
            }
        }
    }
}
