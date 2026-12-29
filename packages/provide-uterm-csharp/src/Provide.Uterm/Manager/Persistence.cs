//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Http;

namespace Provide.Uterm.Manager;

public sealed partial class AgentManager
{
    private readonly Queue<object> _recent = new();
    private long _samples;
    private string SampleFile => Path.Combine(_cfg.TimeseriesDir, $"swarm_timeseries_{_started * 1000:F0}.jsonl");
    internal event Action? Idle;
    internal bool HadClient;

    internal void Begin(Func<string, string?> getenv, string? secret)
    {
        _directory = _cfg.SpawnConfigDir.Length > 0 ? _cfg.SpawnConfigDir : getenv("UTERM_CONFIG_DIR") ?? "";
        _workerSecret = secret;
        Restore();
        _monitor = MonitorAsync();
    }

    private async Task MonitorAsync()
    {
        var health = Now + _cfg.HealthCheckIntervalS;
        var sample = Now + _cfg.TimeseriesIntervalS;
        var save = Now + _cfg.SaveIntervalS;
        var lastActive = Now;
        using var timer = new PeriodicTimer(TimeSpan.FromMilliseconds(100));
        try
        {
            // An idle callback can request shutdown synchronously during this tick.
            while (!_closing.IsCancellationRequested)
            {
                await timer.WaitForNextTickAsync(_closing.Token).ConfigureAwait(false);
                await _gate.WaitAsync(_closing.Token).ConfigureAwait(false);
                try
                {
                    if (_cfg.HealthCheckIntervalS > 0 && Now >= health)
                    {
                        await CheckAsync().ConfigureAwait(false);
                        health = Now + _cfg.HealthCheckIntervalS;
                    }
                    else await PendingAsync().ConfigureAwait(false);
                    if (_cfg.TimeseriesIntervalS > 0 && Now >= sample)
                    {
                        sample = Now + _cfg.TimeseriesIntervalS;
                        Sample();
                    }
                    if (_cfg.SaveIntervalS > 0 && Now >= save)
                    {
                        save = Now + _cfg.SaveIntervalS;
                        Save();
                    }
                    if (!HadClient || Volatile.Read(ref Clients) != 0 || _agents.Values.Any(a => a.Active || a.State == "queued"))
                        lastActive = Now;
                    else if (_cfg.AutoShutdownEnabled && Now - lastActive >= _cfg.AutoShutdownGraceS) Idle?.Invoke();
                }
                catch (Exception e) when (e is IOException or UnauthorizedAccessException)
                {
                    Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.manager").Warn("manager_storage_failed",
                        new Dictionary<string, object?> { ["reason"] = e.GetType().Name });
                }
                finally { _gate.Release(); }
            }
        }
        catch (OperationCanceledException) when (_closing.IsCancellationRequested) { }
    }

    internal void RequestShutdown() => _closing.Cancel();

    internal async Task CloseAsync()
    {
        _closing.Cancel();
        try { if (_monitor != null) await _monitor.ConfigureAwait(false); }
        finally
        {
            await _gate.WaitAsync().ConfigureAwait(false);
            try
            {
                await EndAllAsync().ConfigureAwait(false);
                if (_monitor != null) Save();
            }
            finally { _gate.Release(); }
        }
    }

    private Reply Samples(string path, IQueryCollection query)
    {
        var info = new { path = SampleFile, interval_seconds = _cfg.TimeseriesIntervalS, samples = _samples };
        if (path.EndsWith("/info", StringComparison.Ordinal)) return Reply.Ok(info);
        if (path.EndsWith("/recent", StringComparison.Ordinal))
        {
            if (!int.TryParse(query["limit"].LastOrDefault() ?? "200", out var limit)) return Reply.Error(422, "invalid limit");
            return Reply.Ok(new { rows = _recent.TakeLast(Math.Max(1, limit)).ToArray(), info });
        }
        if (!int.TryParse(query["window_minutes"].LastOrDefault() ?? "120", out var window)) return Reply.Error(422, "invalid window");
        return Reply.Ok(new { window_minutes = window, info, rows = 0, error = "no timeseries plugin configured" });
    }

    private void Sample()
    {
        var agents = List();
        var row = new { ts = Now, reason = "periodic", total_agents = agents.Count, running = agents.Count(a => a.Active),
            completed = agents.Count(a => a.State == "completed"), errors = agents.Count(a => a.State is "error" or "blocked" or "disconnected"),
            stopped = agents.Count(a => a.State == "stopped"), uptime_seconds = Now - _started };
        using var file = FileIo.FileIo.SecureOpenAppend(SampleFile);
        JsonSerializer.Serialize(file, row);
        file.WriteByte(10);
        _recent.Enqueue(row);
        if (_recent.Count > 10000) _recent.Dequeue();
        _samples++;
    }

    private void Save()
    {
        if (_cfg.StateFile.Length == 0) return;
        var path = Path.GetFullPath(_cfg.StateFile);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        var temp = path + "." + Guid.NewGuid().ToString("N");
        try
        {
            var state = new { timestamp = Now, desired_agents = _desired, swarm_paused = _paused, bust_respawn = _bust,
                agents = List().ToDictionary(a => a.AgentId, a => a.Snapshot()) };
            FileIo.FileIo.WritePrivate(temp, JsonSerializer.SerializeToUtf8Bytes(state), toDisk: true);
            File.Move(temp, path, true);
        }
        finally { File.Delete(temp); }
    }

    private void Restore()
    {
        var path = _cfg.StateFile;
        if (!File.Exists(path)) return;
        if (new FileInfo(path) is { LinkTarget: not null } or { Length: > 64 * 1024 * 1024 })
            throw new InvalidOperationException("Invalid manager state file.");
        FileIo.FileIo.KeepToOwner(path);
        var state = JsonNode.Parse(File.ReadAllBytes(path))!.AsObject();
        _desired = (int)Math.Clamp(Number(state["desired_agents"]) ?? 0, 0, _cfg.MaxAgents);
        _paused = (bool?)state["swarm_paused"] ?? false;
        _bust = (bool?)state["bust_respawn"] ?? false;
        if (state["agents"] is not JsonObject agents) return;
        foreach (var (id, value) in agents)
        {
            if (_agents.Count >= _cfg.MaxAgents) break;
            if (!AgentIdPattern().IsMatch(id) || value is not JsonObject saved) continue;
            var agent = new AgentRecord { AgentId = id, State = (string?)saved["state"] ?? "unknown" };
            if (!agent.Finished) agent.State = "stopped";
            foreach (var field in saved.Where(field => agent.Fields.ContainsKey(field.Key)))
                agent.Fields[field.Key] = field.Value?.DeepClone();
            _agents[id] = agent;
        }
    }
}
