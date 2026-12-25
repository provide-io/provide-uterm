//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// <c>recording.retention_s</c>: recordings that were last written longer ago are
/// deleted while the server runs. Port of the reference's <c>sweep_expired_recordings</c>.
/// </summary>
public sealed class ServerRecordingRetentionTests : IDisposable
{
    private const double Now = 1_700_000_000;
    private readonly string _dir = Directory.CreateTempSubdirectory("uterm-retention-").FullName;

    public void Dispose() => Directory.Delete(_dir, recursive: true);

    private string Aged(string name, double seconds)
    {
        var path = Path.Combine(_dir, name);
        if (!File.Exists(path)) File.WriteAllText(path, "{}\n");
        File.SetLastWriteTimeUtc(path, DateTimeOffset.FromUnixTimeSeconds((long)(Now - seconds)).UtcDateTime);
        return path;
    }

    private IEnumerable<string?> Left() => Directory.EnumerateFiles(_dir).Select(Path.GetFileName).Order(StringComparer.Ordinal);

    private static readonly HashSet<string> Nobody = [];

    private static Event Read(string text) =>
        new() { ["event"] = "read", ["data"] = new Dictionary<string, object?> { ["text"] = text } };

    [Fact]
    public void Only_recordings_as_old_as_the_limit_are_deleted()
    {
        Aged("old.jsonl", 60);
        Aged("old.0123.jsonl", 1000);
        Aged("young.jsonl", 59);
        Aged("notes.txt", 1000);
        Directory.CreateDirectory(Path.Combine(_dir, "deeper.jsonl"));

        using var store = new LocalFileStore(_dir);
        var deleted = new List<(string?, double)>();
        store.DeleteOlderThan(60, Now, Nobody, (path, age) => deleted.Add((Path.GetFileName(path), age)), (_, error) => throw error);

        Assert.Equal(["notes.txt", "young.jsonl"], Left());
        Assert.Equal([("old.0123.jsonl", 1000), ("old.jsonl", 60)], deleted.Order());
    }

    /// <summary>
    /// Against testdata/recordingsweep_golden.json, a copy of the TypeScript corpus that is
    /// recorded from Python: a session that is alive keeps its recording, whatever its age.
    /// </summary>
    [Fact]
    public async Task The_recording_of_a_silent_session_stays()
    {
        var retention = Golden("recordingsweep_golden.json", "retention_s").GetInt64();
        foreach (var row in Rows("recordingsweep_golden.json", "sweeps", 9))
        {
            foreach (var path in Directory.EnumerateFiles(_dir)) File.Delete(path);
            foreach (var file in row.GetProperty("ages_s").EnumerateObject()) Aged(file.Name, file.Value.GetInt64());
            var before = Left().ToList();
            var log = new ConcurrentQueue<string>();
            Dictionary<string, string> states = row.GetProperty("sessions").EnumerateObject().ToDictionary(one => one.Name, one => one.Value.GetString()!);
            await using (await C100Server.StartAsync(new C100Server.Options
            {
                Clock = new ManualClock(Now),
                Configure = config => config.Recording.RetentionS = retention,
                Hub = hub => hub.OnLog = (_, message) => log.Enqueue(message),
                Deps = (config, hub) =>
                {
                    Aged("done.jsonl", retention);
                    var deps = C100Server.Default(
                        config, hub, recording: new LocalFileStore(_dir), clock: hub.Clock, recordingSweep: TimeSpan.FromMilliseconds(100));
                    foreach (var id in states.Keys) deps.Registry.Upsert(new() { SessionId = id, ConnectorType = "tunnel", AutoStart = false });
                    foreach (var item in deps.Registry.ListWithDefinitions()) item.Status!.LifecycleState = states.GetValueOrDefault(item.Status.SessionId, "stopped");
                    return deps;
                },
            }))
            {
                // Every file has been looked at once this one is gone twice.
                await UntilAsync(() => !File.Exists(Path.Combine(_dir, "done.jsonl")));
                Aged("done.jsonl", retention);
                await UntilAsync(() => !File.Exists(Path.Combine(_dir, "done.jsonl")));
            }

            Assert.Equal(row.GetProperty("deleted").EnumerateArray().Select(name => name.GetString()), before.Except(Left()));
        }
    }

    [Fact]
    public void One_that_cannot_be_deleted_does_not_keep_the_others()
    {
        Aged("a.jsonl", 60);
        Aged("b.jsonl", 60);
        using var store = new LocalFileStore(_dir)
        {
            DeleteFile = path =>
            {
                if (path.EndsWith("a.jsonl", StringComparison.Ordinal)) throw new IOException("busy");
                File.Delete(path);
            },
        };
        var failed = new List<(string?, string)>();
        store.DeleteOlderThan(60, Now, Nobody, (_, _) => { }, (path, error) => failed.Add((Path.GetFileName(path), error.Message)));
        Assert.Equal([("a.jsonl", "busy")], failed);
        Assert.Equal(["a.jsonl"], Left());
    }

    [Fact]
    public void Without_a_directory_there_is_nothing_to_delete()
    {
        using var store = new LocalFileStore(Path.Combine(_dir, "none"));
        store.DeleteOlderThan(60, Now, Nobody, (_, _) => throw new InvalidOperationException(), (_, error) => throw error);
    }

    private static async Task<C100Server> ServerAsync(IRecordingStore store, long retention, ConcurrentQueue<string> log) =>
        await C100Server.StartAsync(new C100Server.Options
        {
            Clock = new ManualClock(Now),
            Configure = config => config.Recording.RetentionS = retention,
            Hub = hub => hub.OnLog = (level, message) => log.Enqueue($"{level} {message}"),
            Deps = (config, hub) => C100Server.Default(
                config, hub, recording: store, clock: hub.Clock, recordingSweep: TimeSpan.FromMilliseconds(5)),
        });

    private static async Task UntilAsync(Func<bool> condition)
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        while (!condition()) await Task.Delay(5, limit.Token);
    }

    [Fact]
    public async Task The_server_deletes_old_recordings_while_it_runs()
    {
        var log = new ConcurrentQueue<string>();
        var busy = true;
        var store = new LocalFileStore(_dir)
        {
            DeleteFile = path =>
            {
                if (busy) throw new IOException("busy");
                File.Delete(path);
            },
        };
        var old = Aged("old.jsonl", 60);
        Aged("young.jsonl", 0);
        await using (await ServerAsync(store, 60, log))
        {
            await UntilAsync(() => log.Contains($"error recording_retention_sweep_error path={old} error=busy"));
            busy = false;
            await UntilAsync(() => log.Contains($"info recording_retention_sweep path={old} age_s=60"));
        }

        Assert.Equal(["young.jsonl"], Left());
    }

    [Theory]
    [InlineData("no limit", 0)]
    [InlineData("memory", 60)]
    public async Task Without_a_limit_or_without_files_nothing_is_deleted(string kind, long retention)
    {
        Aged("old.jsonl", 60);
        IRecordingStore store = kind == "memory" ? new InMemoryStore() : new LocalFileStore(_dir);
        await using (await ServerAsync(store, retention, []))
        {
            await Task.Delay(50);
        }

        Assert.Equal(["old.jsonl"], Left());
    }
}
