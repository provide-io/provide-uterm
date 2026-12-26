//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json.Nodes;
using YamlDotNet.Core;

namespace Provide.Uterm.Manager;

public sealed partial class AgentManager
{
    private readonly CancellationTokenSource _closing = new();
    private readonly Dictionary<string, WorkerProcess> _workers = new();
    private readonly Dictionary<string, double> _restart = new();
    private readonly Queue<(string Id, string Path)> _queue = new();
    private string _directory = "";
    private string? _workerSecret;
    private string? _lastConfig;
    private int _groupSize;
    private double _delay;
    private double _nextGroup;
    private string _style = "";
    private string _name = "";
    private Task? _monitor;
    private const string SpawnFailed = "agent spawn failed; the manager log has the cause";

    internal static long? Index(string id)
    {
        var clean = id.Trim();
        return clean.StartsWith("agent_", StringComparison.Ordinal)
            && long.TryParse(clean.AsSpan(6), System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out var number)
            && number <= 1_000_000_000_000 ? number : null;
    }

    internal string Allocate()
    {
        foreach (var known in _agents.Keys.Concat(_workers.Keys))
            if (Index(known) is { } index) _index = Math.Max(_index, index + 1);
        string id;
        do { id = $"agent_{_index++:D3}"; } while (_agents.ContainsKey(id));
        return id;
    }

    private async Task<Reply> SpawnAsync(string id, string supplied)
    {
        var (path, error) = WorkerConfig.Check(supplied, _directory);
        if (error != null) return Reply.Error(400, error);
        if (!AgentIdPattern().IsMatch(id) || _closing.IsCancellationRequested || _workers.ContainsKey(id)
            || !_agents.ContainsKey(id) && _agents.Count >= _cfg.MaxAgents) return Reply.Error(400, SpawnFailed);

        try
        {
            var raw = WorkerConfig.Read(path);
            var kind = raw["worker_type"]?.GetValue<string>() ?? "default";
            if (kind == "default" && _cfg.Workers.Count == 1) kind = _cfg.Workers.Keys.Single();
            if (!_cfg.Workers.TryGetValue(kind, out var program) || !await AllowedAsync(id, path, raw).ConfigureAwait(false)
                || _closing.IsCancellationRequested || WorkerConfig.Check(path, _directory).Path != path)
                return Reply.Error(400, SpawnFailed);

            var worker = new WorkerProcess(_cfg, program, path, id, _workerSecret, _style, _name);
            _workers.Add(id, worker);
            var agent = Get(id) ?? new AgentRecord { AgentId = id };
            agent.State = "running";
            agent.WorkerType = kind;
            agent.Fields["config"] = _lastConfig = path;
            agent.Fields["pid"] = worker.Pid;
            agent.Fields["started_at"] = agent.Updated = Now;
            foreach (var key in new[] { "stopped_at", "completed_at", "error_message", "error_type", "error_timestamp", "exit_reason" })
                agent.Fields[key] = null;
            _agents[id] = agent;
            return Reply.Ok(new { agent_id = id, pid = worker.Pid });
        }
        catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException or YamlException or
            System.ComponentModel.Win32Exception or InvalidOperationException or ArgumentException or HttpRequestException or
            TimeoutException or OperationCanceledException or System.Text.Json.JsonException or NotSupportedException or FormatException)
        {
            Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.manager").Warn("agent_spawn_failed",
                new Dictionary<string, object?> { ["agent_id"] = id, ["reason"] = e.GetType().Name });
            return Reply.Error(400, SpawnFailed);
        }
    }

    private Reply Batch(JsonObject body)
    {
        if (body["config_paths"] is not JsonArray { Count: > 0 } paths) return Reply.Error(422, "config_paths must be a nonempty list");
        if (paths.Count > _cfg.MaxAgents) return Reply.Error(422, $"config_paths must not exceed max agents ({_cfg.MaxAgents})");
        var size = body.ContainsKey("group_size") ? Number(body["group_size"]) : 1;
        var delay = body.ContainsKey("group_delay") ? Number(body["group_delay"]) : 12;
        if (size is null or <= 0 or > int.MaxValue || size % 1 != 0 || delay is null or < 0 or > 2073600)
            return Reply.Error(422, "invalid group size or delay");
        var style = (string?)body["name_style"] ?? "random";
        var name = (string?)body["name_base"] ?? "";
        var checkedPaths = new List<string>();
        foreach (var item in paths)
        {
            if (item is not JsonValue v || !v.TryGetValue<string>(out var path)) return Reply.Error(422, "expected a path");
            var check = WorkerConfig.Check(path, _directory);
            if (check.Error != null) return Reply.Error(400, check.Error);
            checkedPaths.Add(check.Path);
        }
        CancelQueue();
        _style = style;
        _name = name;
        _groupSize = (int)size.Value;
        _delay = delay.Value;
        _nextGroup = 0;
        foreach (var path in checkedPaths)
        {
            var id = Allocate();
            if (_agents.Count >= _cfg.MaxAgents) continue;
            var agent = new AgentRecord { AgentId = id, State = "queued" };
            agent.Fields["pid"] = 0;
            agent.Fields["config"] = path;
            _agents[id] = agent;
            _queue.Enqueue((id, path));
        }
        _desired = paths.Count;
        var groups = 1 + (paths.Count - 1) / _groupSize;
        return Reply.Ok(new { status = "spawning", total_agents = paths.Count, group_size = _groupSize,
            group_delay = _delay, total_groups = groups, estimated_time_seconds = (groups - 1) * _delay, desired_agents = _desired });
    }

    private void CancelQueue()
    {
        while (_queue.TryDequeue(out var queued))
        {
            if (Get(queued.Id) is not { State: "queued" } agent) continue;
            agent.State = "stopped";
            agent.Fields["exit_reason"] = "launch_cancelled";
        }
    }

    private async Task StartQueuedAsync(string id, string path)
    {
        var reply = await SpawnAsync(id, path).ConfigureAwait(false);
        if (reply.Status == 200) return;
        var agent = Get(id) ?? new AgentRecord { AgentId = id };
        agent.State = "error";
        agent.Fields["config"] = path;
        agent.Fields["exit_reason"] = "launch_failed";
        agent.Fields["error_message"] = File.Exists(path) ? "Launch failed" : $"Launch failed: Config not found: {path}";
        agent.Fields["error_timestamp"] = Now;
        _agents[id] = agent;
    }

    private async Task StopWorkerAsync(string id)
    {
        _restart.Remove(id);
        if (_workers.Remove(id, out var worker)) await worker.StopAsync().ConfigureAwait(false);
    }

    private async Task<Reply> RemoveAgentAsync(AgentRecord agent)
    {
        var id = agent.AgentId;
        var running = _restart.ContainsKey(id) || _workers.ContainsKey(id) && !agent.Finished;
        await StopWorkerAsync(id).ConfigureAwait(false);
        if (running)
        {
            agent.State = "stopped";
            agent.Fields["stopped_at"] = Now;
            _desired = Math.Max(0, _desired - 1);
        }
        else _agents.TryRemove(id, out _);
        var result = new JsonObject { [running ? "killed" : "removed"] = id, ["desired_agents"] = _desired };
        return Reply.Ok(new { agent_id = id, action = "remove", source = "manager", applied = true, queued = false, result, state = "removed" });
    }

    private async Task<string[]> EndAllAsync()
    {
        CancelQueue();
        _restart.Clear();
        var ids = _workers.Keys.ToArray();
        foreach (var id in ids)
        {
            if (Get(id) is not { } agent) continue;
            agent.State = "stopped";
            agent.Fields["stopped_at"] = Now;
        }
        await Task.WhenAll(_workers.Values.Select(w => w.StopAsync())).ConfigureAwait(false);
        _workers.Clear();
        return ids;
    }

    private async Task<int> PruneAsync()
    {
        var finished = List().Where(a => a.Finished && !_restart.ContainsKey(a.AgentId)).ToList();
        foreach (var agent in finished)
        {
            await StopWorkerAsync(agent.AgentId).ConfigureAwait(false);
            _agents.TryRemove(agent.AgentId, out _);
        }
        return finished.Count;
    }

    private async Task PendingAsync()
    {
        var changed = false;
        if (_queue.Count != 0 && Now >= _nextGroup)
        {
            for (var n = 0; n < _groupSize && _queue.TryDequeue(out var next); n++)
            {
                if (Get(next.Id)?.State == "queued") await StartQueuedAsync(next.Id, next.Path).ConfigureAwait(false);
            }
            _nextGroup = Now + _delay;
            changed = true;
        }
        foreach (var (id, expires) in _restart.ToArray())
        {
            if (expires < Now) { _restart.Remove(id); continue; }
            if (Get(id) is not { Finished: true, ConfigPath: { } path } agent) continue;
            await StopWorkerAsync(id).ConfigureAwait(false);
            agent.Drop();
            await StartQueuedAsync(id, path).ConfigureAwait(false);
            changed = true;
        }
        if (changed) Announce();
    }

    internal async Task RoundAsync()
    {
        await _gate.WaitAsync().ConfigureAwait(false);
        try { await CheckAsync().ConfigureAwait(false); }
        finally { _gate.Release(); }
    }

    private async Task CheckAsync()
    {
        foreach (var (id, process) in _workers.ToArray())
        {
            if (process.ExitCode is not { } exit) continue;
            _workers.Remove(id);
            await process.StopAsync().ConfigureAwait(false);
            if (Get(id) is not { } agent || agent.Finished) continue;
            agent.State = exit == 0 ? "completed" : "error";
            agent.Fields["stopped_at"] = Now;
            agent.Fields["exit_reason"] = exit == 0 ? "target_reached" : $"exit_code_{exit}";
            if (exit == 0) agent.Fields["completed_at"] = Now;
            else
            {
                agent.Fields["error_message"] = $"Process exited with code {exit}";
                agent.Fields["error_timestamp"] = Now;
            }
        }
        foreach (var agent in List().Where(a => a.Active && Now - a.Updated > _cfg.HeartbeatTimeoutS))
        {
            await StopWorkerAsync(agent.AgentId).ConfigureAwait(false);
            agent.State = "error";
            agent.Fields["error_type"] = "HeartbeatTimeout";
            agent.Fields["error_timestamp"] = Now;
            agent.Fields["exit_reason"] = "heartbeat_timeout";
            agent.Fields["stopped_at"] = Now;
            agent.Fields["error_message"] = $"No heartbeat in {_cfg.HeartbeatTimeoutS:F0}s - agent process may have crashed or is stuck";
        }
        if (_bust && !_paused)
        {
            foreach (var agent in List().Where(a => a.State == "running"
                && string.Equals(a.Fields["activity_context"]?.ToString(), "BUST", StringComparison.OrdinalIgnoreCase)))
            {
                await StopWorkerAsync(agent.AgentId).ConfigureAwait(false);
                agent.State = "stopped";
                agent.Fields["exit_reason"] = "bust_respawn";
                agent.Fields["stopped_at"] = Now;
            }
        }
        await PendingAsync().ConfigureAwait(false);
        if (_desired > 0 && !_paused)
        {
            var config = List().Select(a => a.ConfigPath).FirstOrDefault(p => !string.IsNullOrEmpty(p)) ?? _lastConfig;
            await PruneAsync().ConfigureAwait(false);
            var active = List().Where(a => a.Active || a.State == "queued" || _restart.ContainsKey(a.AgentId)).ToList();
            foreach (var excess in active.Skip(_desired))
            {
                await StopWorkerAsync(excess.AgentId).ConfigureAwait(false);
                _agents.TryRemove(excess.AgentId, out _);
            }
            if (config != null)
                for (var i = active.Count; i < _desired && _agents.Count < _cfg.MaxAgents; i++)
                    await StartQueuedAsync(Allocate(), config).ConfigureAwait(false);
        }
        Announce();
    }
}
