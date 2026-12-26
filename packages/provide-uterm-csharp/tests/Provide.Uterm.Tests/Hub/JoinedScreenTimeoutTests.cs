//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Hub;

public sealed class JoinedScreenTimeoutTests
{
    private const string Corpus = "joinscreentimeout_golden.json";

    private sealed class Timer : IClock
    {
        internal readonly TaskCompletionSource Elapsed = new(TaskCreationOptions.RunContinuationsAsynchronously);
        internal List<double> Sleeps { get; } = [];
        public double Monotonic() => 0;
        public double Wall() => 0;
        public Task SleepAsync(double seconds, CancellationToken cancellationToken = default)
        {
            Sleeps.Add(seconds);
            return Elapsed.Task.WaitAsync(cancellationToken);
        }
    }

    private sealed class Peer : IWorkerWs
    {
        internal List<string> Questions { get; } = [];
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            foreach (var control in new ControlFrameDecoder().Feed(payload).OfType<ControlChunk>())
                Questions.Add((string)control.Control["req_id"]!);
            return Task.CompletedTask;
        }
    }

    [Fact]
    public async Task Once_per_waiting_group()
    {
        foreach (var row in Rows(Corpus, "cases", 3))
        {
            var clock = new Timer();
            var mode = Text(row, "mode")!;
            var hub = new TermHub(new() { Clock = clock, JoinScreenTimeout = mode });
            var peer = new Peer();
            var waiting = new RecordingBrowser();
            var left = new RecordingBrowser();
            var bystander = new RecordingBrowser();
            Assert.True(await hub.Conn.RegisterWorkerAsync("w", peer));
            foreach (var browser in new[] { waiting, left, bystander }) hub.Conn.RegisterBrowser("w", browser, "viewer");
            await hub.Screens.RequestAsync("w", left);
            await hub.Screens.RequestAsync("w", waiting);
            hub.Conn.CleanupBrowser("w", left);
            Assert.Single(peer.Questions);
            var task = hub.Registry.Get("w")!.ScreenTimeoutTask;
            clock.Elapsed.SetResult();
            await task.WaitAsync(TimeSpan.FromSeconds(5));
            Assert.Equal(mode == "keep" ? Array.Empty<double>() : [Golden(Corpus, "seconds").GetDouble()], clock.Sleeps);
            Assert.Equal(1 + row.GetProperty("asked").GetInt32(), peer.Questions.Count);
            Assert.Distinct(peer.Questions);
            Assert.All(peer.Questions, id => Assert.StartsWith("join:", id, StringComparison.Ordinal));
            Assert.Empty(left.Payloads);
            Assert.Empty(bystander.Payloads);
            if (row.GetProperty("warned").GetBoolean())
            {
                var warning = Assert.Single(waiting.Frames());
                foreach (var field in Golden(Corpus, "warning").EnumerateObject()) Assert.Equal(field.Value.GetString(), warning[field.Name]);
            }
            else Assert.Empty(waiting.Payloads);
        }
    }

    [Theory]
    [InlineData("answer")]
    [InlineData("disconnect")]
    [InlineData("replace")]
    [InlineData("leave")]
    public async Task Cancel_when_nobody_is_waiting(string how)
    {
        var hub = new TermHub(new() { Clock = new Timer(), JoinScreenTimeout = "retry" });
        var peer = new Peer();
        var browser = new RecordingBrowser();
        Assert.True(await hub.Conn.RegisterWorkerAsync("w", peer));
        hub.Conn.RegisterBrowser("w", browser, "viewer");
        await hub.Screens.RequestAsync("w", browser);
        var task = hub.Registry.Get("w")!.ScreenTimeoutTask;
        Assert.False(task.IsCompleted);
        switch (how)
        {
            case "answer": await hub.Screens.ShowAsync("w", peer, new() { ["type"] = "snapshot", ["screen"] = "new" }, default); break;
            case "disconnect": hub.Conn.DeregisterWorker("w", peer); break;
            case "replace": Assert.True(await hub.Conn.RegisterWorkerAsync("w", new Peer())); break;
            case "leave": hub.Conn.CleanupBrowser("w", browser); break;
        }
        await task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Single(peer.Questions);
    }
}
