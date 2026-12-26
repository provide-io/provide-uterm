//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Tunnel;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

/// <summary>
/// Whoever holds a lease reads a screen it has not read yet: newer by the number of its
/// event and not by the clock. The cases of test_snapshot_wait_freshness_gate.py. The
/// second half is the screen of a tunnel, which is one like any other.
/// </summary>
public sealed class HijackSnapshotWaitTests
{
    private const string Worker = "w";
    private const string Lease = $"/worker/{Worker}/hijack/h1";

    private static async Task<(C100Server Server, RecordingWorker Worker, HttpClient Http)> LeasedAsync()
    {
        // A session of its own, as the one there is has a shell that shows a screen too.
        var s = await C100Server.StartAsync(new C100Server.Options
        {
            Configure = cfg => cfg.Sessions = [new SessionDefinition { SessionId = Worker, Visibility = "public", AutoStart = false }],
        });
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(Worker, worker);
        s.Hub.Registry.Get(Worker)!.HijackSession = new HijackSession
        {
            HijackId = "h1",
            Owner = "alice",
            AcquiredBy = "alice",
            LeaseExpiresAt = s.Hub.Clock.Monotonic() + 600,
        };
        return (s, worker, s.Http(s.AdminToken));
    }

    private static void Show(C100Server s, IWorkerWs worker, string screen, double ts) =>
        Assert.NotNull(s.Hub.Router.CommitSnapshot(
            Worker, worker, new() { ["type"] = "snapshot", ["screen"] = screen, ["ts"] = ts }));

    private static string? Screen(JsonElement body) => Text(body.GetProperty("snapshot"), "screen");

    [Fact]
    public async Task A_screen_is_read_once_and_the_next_is_waited_for()
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;

        // Pushed before it was asked for, by a worker whose clock is years behind.
        Show(s, worker, "first", 1.0);
        var (status, body) = await SendAsync(http, "GET", Lease + "/snapshot?wait_ms=10000");
        Assert.Equal((200, "first", 1), (status, Screen(body), body.GetProperty("snapshot").GetProperty("event_seq").GetInt32()));
        Assert.True(body.GetProperty("lease_expires_at").GetDouble() > s.Hub.Clock.Wall());

        // The same one again is no news.
        (_, body) = await SendAsync(http, "GET", Lease + "/snapshot?wait_ms=50");
        Assert.Equal(JsonValueKind.Null, body.GetProperty("snapshot").ValueKind);
        Assert.Equal(JsonValueKind.Null, body.GetProperty("prompt_id").ValueKind);

        var asked = worker.Requests;
        var reading = SendAsync(http, "GET", Lease + "/snapshot?wait_ms=10000");
        while (worker.Requests == asked) await Task.Delay(1);
        Show(s, worker, "second", 0.5);
        Assert.Equal("second", Screen((await reading).Body));
    }

    [Fact]
    public async Task The_wait_ends_with_its_time_or_its_session()
    {
        var logged = new List<string>();
        var clock = new ManualClock();
        var hub = new TermHub(new TermHubConfig { Clock = clock, OnLog = (_, message) => logged.Add(message) });
        hub.Conn.RegisterWorker("w", new RecordingWorker());
        // The clock moves on by a second for each look, and there is a last look at the end.
        Assert.Null(await hub.Polling.WaitForSnapshotAsync("w", 3000, 0, default));
        Assert.Equal([0.08, 0.08, 0.08], clock.Sleeps());
        Assert.Equal("snapshot_wait_timeout worker_id=w timeout_ms=3000", Assert.Single(logged));

        Assert.Null(await hub.Polling.WaitForSnapshotAsync("ghost", 3000, 0, default));
        Assert.Equal(3, clock.Sleeps().Count);
    }

    [Theory]
    [InlineData("50", 200)]
    [InlineData("49", 422)]
    [InlineData("10001", 422)]
    [InlineData("soon", 422)]
    [InlineData("", 422)]
    public async Task The_time_to_wait_has_bounds(string wait, int expected)
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        Show(s, worker, "x", 1.0);
        var (status, body) = await SendAsync(http, "GET", $"{Lease}/snapshot?wait_ms={wait}");
        Assert.Equal(expected, status);
        if (expected == 422) Assert.Equal("wait_ms must be a whole number from 50 to 10000", Detail(body));
    }

    private static Task<bool> TunnelledAsync(C100Server s, IWorkerWs worker, string json) =>
        s.Server.ProcessTunnelFrameAsync(
            Worker, worker, TunnelCodec.DecodeFrame(TunnelCodec.EncodeControlBytes(Encoding.UTF8.GetBytes(json))), new TunnelText());

    [Fact]
    public async Task A_tunnel_shows_its_prompt_and_the_keys_wait_for_it()
    {
        var (s, worker, http) = await LeasedAsync();
        await using var server = s;
        using var client = http;
        Assert.True(await TunnelledAsync(s, worker, """
            {"type":"snapshot","screen":"Password: ","cols":132,"rows":43,"cursor":{"x":10,"y":2},
             "prompt_detected":{"prompt_id":"password"},"ts":7.5,"rubbish":1}
            """));

        var shown = s.Hub.Router.GetLastSnapshot(Worker)!;
        Assert.Equal((132L, 43L, 7.5, 1), (shown["cols"], shown["rows"], shown["ts"], shown["event_seq"]));
        Assert.False(shown.ContainsKey("rubbish"));
        var kept = Assert.Single(s.Hub.Router.GetRecentEvents(Worker, 10), one => one["type"] is "snapshot");
        var data = (Dictionary<string, object?>)kept["data"]!;
        Assert.Equal(("password", 1, 1), (data["prompt_id"], data["event_seq"], kept["seq"]));

        var (status, answer) = await SendAsync(
            http, "POST", Lease + "/send", """{"keys":"x","expect_prompt_id":"password","timeout_ms":100}""");
        Assert.Equal((200, "password"), (status, Text(answer, "matched_prompt_id")));
    }

    [Fact]
    public async Task A_tunnel_screen_that_nobody_can_use_is_dropped()
    {
        var logged = new List<string>();
        await using var s = await C100Server.StartAsync(new C100Server.Options
        {
            Hub = hub => hub.OnLog = (level, message) => { lock (logged) logged.Add($"{level} {message}"); },
        });
        var worker = new RecordingWorker();
        s.Hub.Conn.RegisterWorker(Worker, worker);
        Assert.True(await TunnelledAsync(s, worker, """{"type":"snapshot","screen":"x","cursor":"here"}"""));
        Assert.Null(s.Hub.Router.GetLastSnapshot(Worker));
        lock (logged)
        {
            Assert.Contains(
                $"warning tunnel_bad_snapshot worker_id={Worker} error=cursor: Input should be a valid dictionary", logged);
        }
    }
}
