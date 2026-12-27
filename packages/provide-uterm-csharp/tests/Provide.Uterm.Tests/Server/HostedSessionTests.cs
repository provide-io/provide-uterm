//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Text.Json;
using Provide.Uterm.Connectors;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tests.Hub;
using static Provide.Uterm.Tests.SecurityCorpus;
using FrameList = System.Collections.Generic.IReadOnlyList<System.Collections.Generic.Dictionary<string, object?>>;

namespace Provide.Uterm.Tests.Server;

/// <summary>How a session runs, fails, comes back and ends, testdata/sessionruntime_golden.json.</summary>
public sealed class HostedSessionTests
{
    private const string Corpus = "sessionruntime_golden.json";
    private const string Id = "s1";

    /// <summary>A connector whose other side is the test.</summary>
    private sealed class Puppet(Func<CancellationToken, Task>? open = null) : IPolledConnector
    {
        private readonly TaskCompletionSource _gone = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public int Ends { get; private set; }

        public List<string> Modes { get; } = [];

        public void Leave() => _gone.TrySetResult();

        public Task OpenAsync(CancellationToken ct) => open is null ? Task.CompletedTask : open(ct);

        public Task EndAsync()
        {
            Ends++;
            Leave();
            return Task.CompletedTask;
        }

        public bool IsConnected() => !_gone.Task.IsCompleted;

        public Task WaitForOutputAsync(CancellationToken ct) => _gone.Task.WaitAsync(ct);

        public FrameList Poll() => [];

        public Task<FrameList> AnswerInputAsync(string data, CancellationToken ct) => Task.FromResult<FrameList>([]);

        public FrameList HandleControl(string action) => [];

        public FrameList SetMode(string mode)
        {
            Modes.Add(mode);
            return [];
        }

        public FrameList ClearScreen() => [];

        public Dictionary<string, object?> GetSnapshot() => new() { ["type"] = "snapshot", ["screen"] = "here" };

        public string GetAnalysis() => "a puppet";
    }

    /// <summary>A session, what its status says, and what became of it on the way.</summary>
    private sealed class Stage
    {
        private readonly SessionStatus _status = new() { SessionId = Id, DisplayName = Id, ConnectorType = "telnet", Visibility = "public" };
        private readonly Func<int, IHostedConnector> _made;

        public Stage(Func<int, IHostedConnector> made, TermHubConfig? hub = null)
        {
            _made = made;
            Hub = new TermHub(hub ?? new TermHubConfig());
            Session = new HostedSession(
                () => _made(++Built),
                (connector, isNew) =>
                {
                    Presented.Add(isNew);
                    var recorder = new SessionRecorder(
                        Id, Hub.Clock, () => true, false, null, new SessionAnnotator(new Provide.Uterm.Annotation.PatternDetector([]), () => true),
                        entries =>
                        {
                            lock (Recorded) Recorded.AddRange(entries.Select(entry => (string)entry["event"]!));
                            return Task.CompletedTask;
                        });
                    return Link = new LocalWorkerLink(Hub, Id, connector, recorder);
                },
                () => InputModes.Open,
                change => { lock (_status) change(_status); },
                Hub.Clock,
                text => text.Replace("hunter2", "***", StringComparison.Ordinal),
                line => { lock (Log) Log.Add(line); });
        }

        public TermHub Hub { get; }

        public HostedSession Session { get; }

        public LocalWorkerLink? Link { get; private set; }

        public int Built { get; private set; }

        public List<bool> Presented { get; } = [];

        public List<string> Recorded { get; } = [];

        public List<string> Log { get; } = [];

        public (string State, bool Connected, string? Error, bool IsAtRest) Status
        {
            get { lock (_status) return (_status.LifecycleState, _status.Connected, _status.LastError, _status.StoppedAt is not null); }
        }

        public async Task UntilAsync(Func<(string State, bool Connected, string? Error, bool IsAtRest), bool> holds)
        {
            var since = Stopwatch.StartNew();
            while (!holds(Status))
            {
                Assert.True(since.Elapsed < TimeSpan.FromSeconds(10), $"it stays at {Status}");
                await Task.Delay(5);
            }
        }

        public Task UntilRowAsync(string row) => UntilAsync(status => status == Expected(row));
    }

    private static (string State, bool Connected, string? Error, bool IsAtRest) Expected(string row)
    {
        var status = Golden(Corpus, row);
        return (Text(status, "lifecycle_state")!, status.GetProperty("connected").GetBoolean(), Text(status, "last_error"), status.GetProperty("stopped_at_set").GetBoolean());
    }

    private static Task Forever(CancellationToken ct) => Task.Delay(Timeout.Infinite, ct);

    [Fact]
    public async Task One_that_nobody_started_is_stopped_and_one_that_connects_is_starting()
    {
        var puppet = new Puppet(Forever);
        var stage = new Stage(_ => puppet);
        Assert.Equal(Expected("initial"), stage.Status);

        stage.Session.Start();
        await stage.UntilAsync(_ => stage.Built == 1);
        Assert.Equal(Expected("starting"), stage.Status);
        Assert.False(stage.Session.Settled.IsCompleted);

        await stage.Session.StopAsync().WaitAsync(TimeSpan.FromSeconds(10));
        Assert.Equal((1, false, true), (puppet.Ends, stage.Session.IsRunning, stage.Session.Settled.IsCompleted));
    }

    [Fact]
    public async Task One_that_was_stopped_before_it_started_does_not_start()
    {
        var stage = new Stage(_ => new Puppet());
        await stage.Session.StopAsync();
        stage.Session.Start();
        Assert.Equal((0, Expected("initial")), (stage.Built, stage.Status));
    }

    [Fact]
    public async Task The_server_reports_an_unknown_registered_connector_as_permanently_failed()
    {
        await using var server = await C100Server.StartAsync(new()
        {
            Configure = config => config.Sessions[^1].ConnectorType = "no-such-connector",
        });
        using var http = server.Http(server.AdminToken);
        var (code, status) = await SendAsync(http, "POST", $"/api/sessions/{C100Server.Session}/connect", "{}");
        Assert.Equal(200, code);
        Assert.Equal(Expected("unsupported_connector"), (
            Text(status, "lifecycle_state"), status.GetProperty("connected").GetBoolean(),
            Text(status, "last_error"), status.GetProperty("stopped_at").ValueKind == JsonValueKind.Number));
    }

    [Fact]
    public async Task What_can_never_work_is_not_tried_again()
    {
        foreach (var refusal in new Exception[]
                 {
                     new NotSupportedException("unsupported connector_type: 'no-such-connector'"),
                     new ArgumentException("unsupported connector_type: 'no-such-connector'"),
                     new EgressBlockedException("unsupported connector_type: 'no-such-connector'"),
                 })
        {
            var stage = new Stage(_ => throw refusal);
            stage.Session.Start();
            await stage.UntilRowAsync("unsupported_connector");
            await stage.Session.Settled;
            Assert.Equal(1, stage.Built);
        }
    }

    [Fact]
    public async Task One_whose_other_side_ends_is_stopped_and_says_so()
    {
        var puppet = new Puppet();
        var stage = new Stage(_ => puppet);
        stage.Session.Start();
        await stage.UntilRowAsync("recovered");
        Assert.Equal("a puppet", stage.Session.Analysis());
        puppet.Leave();
        await stage.UntilRowAsync("upstream_ended");
        await stage.UntilAsync(_ => !stage.Session.IsRunning);
        Assert.Equal((1, null, false), (puppet.Ends, stage.Session.Analysis(), stage.Link!.IsActive));
        Assert.DoesNotContain("runtime_error", stage.Recorded);
    }

    /// <summary>An error that may pass is shown, with its secrets taken out, and it tries again.</summary>
    [Fact]
    public async Task One_that_fails_to_connect_tries_again()
    {
        var goOn = new TaskCompletionSource();
        List<Puppet> puppets =
        [
            new(_ => throw new IOException("no way in with hunter2")), new(_ => throw new IOException("the hub is away")), new(_ => goOn.Task),
        ];
        var stage = new Stage(attempt => puppets[attempt - 1]);
        stage.Session.Start();
        await stage.Session.Settled;
        Assert.Equal(("error", false, "no way in with ***", false), stage.Status);

        await stage.UntilRowAsync("reconnecting");
        goOn.SetResult();
        await stage.UntilRowAsync("recovered");
        Assert.Equal([1, 1, 0], puppets.Select(puppet => puppet.Ends));
        Assert.DoesNotContain(stage.Log, line => line.Contains("hunter2", StringComparison.Ordinal));
        await stage.Session.StopAsync();
    }

    [Fact]
    public void It_waits_longer_after_each_failure() =>
        Assert.Equal([0.25, 0.5, 1, 2, 5], HostedSession.Backoff.Select(wait => wait.TotalSeconds));

    [Fact]
    public async Task One_that_another_worker_took_over_is_stopped()
    {
        var puppet = new Puppet();
        var stage = new Stage(_ => puppet);
        stage.Session.Start();
        await stage.UntilRowAsync("recovered");
        Assert.True(await stage.Hub.Conn.RegisterWorkerAsync(Id, new RecordingWorker()));
        await stage.UntilRowAsync("replaced");
        await stage.UntilAsync(_ => puppet.Ends == 1);
        Assert.Equal(1, stage.Built);
    }

    /// <summary>A hub that lets go of it is one failure; the other side is still there and stays.</summary>
    [Fact]
    public async Task One_that_the_hub_lets_go_of_is_presented_again()
    {
        var puppet = new Puppet();
        var stage = new Stage(_ => puppet);
        stage.Session.Start();
        await stage.UntilRowAsync("recovered");
        var first = stage.Link!;
        first.Abort();
        await stage.UntilAsync(status => status.Error == "the hub closed the connection");
        await stage.UntilAsync(status => status == Expected("recovered") && stage.Link != first);
        Assert.Equal((1, 0), (stage.Built, puppet.Ends));
        Assert.Equal([true, false], stage.Presented);
        Assert.Contains("runtime_error", stage.Recorded);
        await stage.Session.StopAsync();
    }

    /// <summary>One whose other side left while the hub was away begins anew.</summary>
    [Fact]
    public async Task One_that_lost_both_sides_connects_both_again()
    {
        List<Puppet> puppets = [new(), new()];
        var stage = new Stage(attempt => puppets[attempt - 1]);
        stage.Session.Start();
        await stage.UntilRowAsync("recovered");
        stage.Link!.Abort();
        await stage.UntilAsync(status => status.State == "error");
        puppets[0].Leave();
        await stage.UntilAsync(status => status == Expected("recovered") && stage.Built == 2);
        Assert.Equal(1, puppets[0].Ends);
        await stage.Session.StopAsync();
    }

    [Fact]
    public async Task A_hub_that_is_full_is_asked_again()
    {
        var stage = new Stage(_ => new Puppet(), new TermHubConfig { MaxWorkers = 1 });
        var other = new RecordingWorker();
        Assert.True(await stage.Hub.Conn.RegisterWorkerAsync("other", other));
        stage.Session.Start();
        await stage.UntilAsync(status => status.Error == "the hub takes no more workers");
        await stage.Hub.Conn.ReconcileWorkerDisconnectAsync("other", other);
        stage.Hub.Router.PruneIfIdle("other");
        await stage.UntilRowAsync("recovered");
        await stage.Session.StopAsync();
    }

    /// <summary>Over the server: a start is not a second one, a stop is the reference's, and who asks for it back gets it.</summary>
    [Fact]
    public async Task A_session_is_started_once_and_stopped_as_the_reference_does()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        async Task<(int, string?, bool, string?, bool)> AskAsync(string method, string path, string? body = "{}")
        {
            var (code, status) = await SendAsync(http, method, path, body);
            return (code, Text(status, "lifecycle_state"), status.GetProperty("connected").GetBoolean(), Text(status, "last_error"), status.GetProperty("stopped_at").ValueKind == JsonValueKind.Number);
        }

        Assert.Equal((200, "running", true, null, false), await AskAsync("POST", $"/api/sessions/{C100Server.Session}/connect"));
        var workers = server.Hub.Registry.Get(C100Server.Session)!.WorkerWs;
        Assert.Equal((200, "running", true, null, false), await AskAsync("POST", $"/api/sessions/{C100Server.Session}/connect"));
        Assert.Same(workers, server.Hub.Registry.Get(C100Server.Session)!.WorkerWs);
        var (state, connected, error, isAtRest) = Expected("stopped");
        Assert.Equal((200, state, connected, error, isAtRest), await AskAsync("POST", $"/api/sessions/{C100Server.Session}/disconnect"));
        Assert.Equal((200, "running", true, null, false), await AskAsync("POST", $"/api/sessions/{C100Server.Session}/restart"));
    }
}
