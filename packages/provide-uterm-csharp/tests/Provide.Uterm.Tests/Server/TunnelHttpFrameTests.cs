//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// The HTTP channel of a tunnel carries what its agent saw of HTTP. The agent is no part
/// of the server, so nothing that it sends there may look like a frame of the server's own.
/// </summary>
public sealed class TunnelHttpFrameTests
{
    [Theory]
    [InlineData("""{"type":"http_req","id":"r1"}""", true)]
    [InlineData("""{"type":"http_inspect_state","enabled":true}""", true)]
    [InlineData("""{"type":"http"}""", true)]
    [InlineData("""{"type":"hijack_state","hijacked":true,"owner":"me"}""", false)]
    [InlineData("""{"type":"input_mode_changed","input_mode":"open"}""", false)]
    [InlineData("""{"type":"worker_disconnected"}""", false)]
    [InlineData("""{"type":"presence_sync","users":[]}""", false)]
    [InlineData("""{"type":"snapshot","screen":"$ "}""", false)]
    [InlineData("""{"type":"term","data":"x"}""", false)]
    [InlineData("""{"type":" http_req"}""", false)]
    [InlineData("""{"type":"HTTP_req"}""", false)]
    [InlineData("""{"type":""}""", false)]
    [InlineData("""{"id":"r1"}""", true)]
    public async Task Only_what_is_about_http_reaches_browsers_and_watchers(string payload, bool passes)
    {
        await using var server = await C100Server.StartAsync();
        var worker = new Silent();
        Assert.True(server.Hub.Conn.RegisterWorker("tw", worker));
        var before = server.Hub.Registry.Get("tw")!.Events.Count;

        var frame = new TunnelFrame { Channel = TunnelProtocol.ChannelHttp, Payload = Encoding.UTF8.GetBytes(payload) };
        Assert.True(await server.Server.ProcessTunnelFrameAsync("tw", worker, frame, new TunnelText()));

        var events = server.Hub.Registry.Get("tw")!.Events.Skip(before).ToList();
        Assert.Equal(passes ? 1 : 0, events.Count);
    }

    private sealed class Silent : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }
}
