//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Http;

namespace Provide.Uterm.Manager;

public sealed partial class ManagerConfig
{
    public int MaxAgents { get; set; } = 200;
    public string StateFile { get; set; } = "";
    public string TimeseriesDir { get; set; } = "logs/metrics";
    public string SpawnConfigDir { get; set; } = "";
    public string SpawnPolicyWebhookUrl { get; set; } = "";
    public string SpawnPolicyWebhookSecret { get; set; } = "";
    public double SpawnPolicyWebhookTimeoutS { get; set; } = 2;
    public ServerConfig.EgressProxy? EgressProxyUrl { get; set; }
    public string WorkerEnvPrefix { get; set; } = "UTERM_";
    public int WorkerRlimitNofileSoft { get; set; }
    public int WorkerRlimitNofileHard { get; set; }
    public int WorkerRlimitAsMb { get; set; }
    public int WorkerRlimitCpuS { get; set; }
    public double HealthCheckIntervalS { get; set; } = 10;
    public double HeartbeatTimeoutS { get; set; } = 60;
    public double SaveIntervalS { get; set; } = 60;
    public double TimeseriesIntervalS { get; set; } = 20;
    public bool AutoShutdownEnabled { get; set; }
    public double AutoShutdownGraceS { get; set; } = 30;
    public Dictionary<string, WorkerProgram> Workers { get; } = new();
    public Func<string, object?>? LoadIdentity { get; set; }

    internal void Validate()
    {
        if (MaxAgents is < 0 or > 10000 || Port is < 0 or > 65535 || string.IsNullOrWhiteSpace(Host))
            throw new InvalidOperationException("Invalid manager capacity or address.");
        if (new[] { HealthCheckIntervalS, HeartbeatTimeoutS, SaveIntervalS, TimeseriesIntervalS, AutoShutdownGraceS, SpawnPolicyWebhookTimeoutS }
            .Any(n => !double.IsFinite(n) || n is < 0 or > 2073600))
            throw new InvalidOperationException("Manager intervals must be between zero and 24 days.");
        if (new[] { WorkerRlimitNofileSoft, WorkerRlimitNofileHard, WorkerRlimitAsMb, WorkerRlimitCpuS }.Any(n => n < 0)
            || (WorkerRlimitNofileHard > 0 && WorkerRlimitNofileSoft > WorkerRlimitNofileHard))
            throw new InvalidOperationException("Invalid worker limits.");
        if (new[] { WorkerEnvPrefix, AuthTokenEnvVar, AuthWorkerTokenEnvVar }.Any(name => string.IsNullOrWhiteSpace(name)
            || char.IsDigit(name[0]) || name.Any(c => c != '_' && !char.IsAsciiLetterOrDigit(c)))
            || string.Equals(AuthTokenEnvVar, AuthWorkerTokenEnvVar, StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("Invalid worker environment settings.");
    }
}

/// <summary>Trusted program and fixed arguments. Each launch appends the checked config path and agent id.</summary>
public sealed record WorkerProgram(string Executable, params string[] Arguments);

public sealed partial class AgentManager
{
    private readonly SemaphoreSlim _gate = new(1, 1);
    private readonly double _started = Now;
    private bool _paused;
    private bool _bust;
    private int _desired;
    private long _index;
    internal static double Now => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
    internal static double? Number(JsonNode? value) =>
        double.TryParse(value?.ToString(), NumberStyles.Float, CultureInfo.InvariantCulture, out var n) && double.IsFinite(n) ? n : null;

    private object Snapshot()
    {
        var agents = List();
        return new
        {
            total_agents = agents.Count, running = agents.Count(a => a.Active), completed = agents.Count(a => a.State == "completed"),
            errors = agents.Count(a => a.State is "error" or "blocked" or "disconnected"), stopped = agents.Count(a => a.State == "stopped"),
            uptime_seconds = Now - _started, timeseries_file = SampleFile, timeseries_interval_seconds = _cfg.TimeseriesIntervalS,
            timeseries_samples = _samples, swarm_paused = _paused, bust_respawn = _bust, desired_agents = _desired,
            agents = agents.Select(a => a.Snapshot()).ToArray(),
        };
    }

    internal async Task<object> SnapshotAsync(CancellationToken token)
    {
        await _gate.WaitAsync(token).ConfigureAwait(false);
        try { return Snapshot(); }
        finally { _gate.Release(); }
    }

    internal async Task<Reply> DispatchAsync(HttpRequest request, string path)
    {
        JsonObject body = new();
        if (request.Method == "POST" && request.Body.Length > 0)
        {
            try
            {
                var json = await JsonNode.ParseAsync(request.Body, cancellationToken: request.HttpContext.RequestAborted).ConfigureAwait(false);
                if (json is not JsonObject obj) return Reply.Error(422, "expected an object");
                body = obj;
                _ = body.Count;
            }
            catch (Exception e) when (e is JsonException or ArgumentException or InvalidOperationException)
            {
                return Reply.Error(422, "invalid JSON");
            }
        }
        await _gate.WaitAsync(request.HttpContext.RequestAborted).ConfigureAwait(false);
        try
        {
            if (_closing.IsCancellationRequested) return Reply.Error(503, "shutting down");
            var parts = path.Split('/');
            var result = parts is ["", "agent", _, ..] ?
                await AgentAsync(request.Method, parts[2], parts.Length == 3 ? "" : parts.Length == 4 ? parts[3] : "?", body, request.Query).ConfigureAwait(false)
                : await FleetAsync(request.Method, path, body, request.Query).ConfigureAwait(false);
            if (request.Method != "GET" && result.Status == 200) Announce();
            return result;
        }
        catch (Exception e) when (e is InvalidOperationException or FormatException or OverflowException or JsonException or ArgumentException)
        {
            return Reply.Error(422, "invalid request");
        }
        finally { _gate.Release(); }
    }

    private static Reply Missing(string name) => new(422, new { detail = new[] { new { type = "missing", loc = new[] { "query", name }, msg = "Field required", input = (object?)null } } });

    private async Task<Reply> AgentAsync(string method, string id, string action, JsonObject body, IQueryCollection query)
    {
        if (!AgentIdPattern().IsMatch(id)) return Reply.Error(400, "Invalid agent id");
        var agent = Get(id);
        if (method == "POST" && action is "status" or "register")
        {
            var created = agent == null;
            if (created && _agents.Count >= _cfg.MaxAgents) return Reply.Error(429, $"Max agents ({_cfg.MaxAgents}) reached");
            agent ??= new AgentRecord { AgentId = id, State = action == "register" ? "unknown" : "running" };
            if (created && action == "status")
            {
                agent.Fields["started_at"] = Now;
                agent.Fields["pid"] = 0;
            }
            var reply = agent.Report(body, action == "register", created, _paused);
            if (reply.Status == 200) _agents[id] = agent;
            return reply;
        }
        if (method == "GET" && action == "session-data")
        {
            if (_cfg.LoadIdentity is null) return Reply.Error(503, "Identity store not configured");
            return _cfg.LoadIdentity(id) is { } record ? Reply.Ok(record) : Reply.Error(404, $"No persisted session data for {id}");
        }
        var turns = body.ContainsKey("turns") ? Number(body["turns"]) : 0;
        if (action == "set-directive" && (turns is null or < int.MinValue or > int.MaxValue || turns % 1 != 0))
            return Reply.Error(422, "turns must be an integer");
        if (agent is null) return Reply.Error(404, $"Agent {id} not found");
        switch (method, action)
        {
            case ("GET", "status" or "details"): return Reply.Ok(agent.Snapshot());
            case ("GET", "events"): return agent.Events();
            case ("DELETE", ""): return await RemoveAgentAsync(agent).ConfigureAwait(false);
            case ("POST", "pause" or "resume" or "restart"):
                agent.Paused = action == "pause";
                if (action == "restart" && agent.ConfigPath != null) _restart[id] = Now + 60;
                return agent.Queue(action, new());
            case ("POST", "cancel-command"): return agent.Cancel();
            case ("POST", "set-goal"):
                return query["goal"].LastOrDefault() is { } goal ? agent.Queue("set_goal", new() { ["goal"] = goal }) : Missing("goal");
            case ("POST", "set-directive"):
                return agent.Queue("set_directive", new() { ["directive"] = body["directive"]?.ToString() ?? "", ["turns"] = (int)turns!.Value });
            default: return Reply.Error(404, "not found");
        }
    }

    private async Task<Reply> FleetAsync(string method, string path, JsonObject body, IQueryCollection query)
    {
        switch (method, path)
        {
            case ("GET", "/swarm/status"): return Reply.Ok(Snapshot());
            case ("GET", "/agents"):
                var state = query["state"].LastOrDefault();
                if (!bool.TryParse(query["interactive_only"].LastOrDefault() ?? "false", out var only)) return Reply.Error(422, "invalid interactive_only");
                var rows = new List<JsonObject>();
                foreach (var a in List().OrderByDescending(a => a.Updated).ThenByDescending(a => a.AgentId, StringComparer.Ordinal))
                {
                    var interactive = a.Fields["session_id"] != null && a.ConfigPath?.StartsWith("mcp://", StringComparison.Ordinal) == true;
                    if (only && !interactive || state != null && state != a.State) continue;
                    var status = a.Snapshot();
                    status["interactive"] = interactive;
                    rows.Add(status);
                }
                return Reply.Ok(new { total = rows.Count, agents = rows });
            case ("GET", "/swarm/timeseries/summary" or "/swarm/timeseries/info" or "/swarm/timeseries/recent"):
                return Samples(path, query);
            case ("POST", "/swarm/desired"):
                var number = body.ContainsKey("count") ? Number(body["count"]) : 0;
                if (number is null || body["count"]?.GetValueKind() == JsonValueKind.String && !int.TryParse(body["count"]!.ToString(), out _))
                    return Reply.Error(400, "count must be an integer");
                var count = Math.Truncate(number.Value);
                if (count < 0) return Reply.Error(400, "count must be >= 0");
                if (count > _cfg.MaxAgents) return Reply.Error(400, $"count must be <= max agents ({_cfg.MaxAgents})");
                _desired = (int)count;
                return Reply.Ok(new { desired_agents = _desired });
            case ("POST", "/swarm/pause" or "/swarm/resume"):
                _paused = path.EndsWith("/pause", StringComparison.Ordinal);
                var changed = List().Where(a => a.Paused || _paused && a.Active).ToList();
                foreach (var a in changed) a.Paused = _paused;
                return _paused ? Reply.Ok(new { paused = true, affected = changed.Count }) : Reply.Ok(new { paused = false, resumed = changed.Count });
            case ("POST", "/swarm/bust-respawn"):
                if (!body.ContainsKey("enabled")) _bust = !_bust;
                else if (body["enabled"]?.GetValueKind() is not (JsonValueKind.False or JsonValueKind.True)) return Reply.Error(422, "enabled must be a boolean");
                else _bust = (bool)body["enabled"]!;
                return Reply.Ok(new { bust_respawn = _bust });
            case ("POST", "/swarm/spawn"):
                if (query["config_path"].LastOrDefault() is not { } config) return Missing("config_path");
                var id = query["agent_id"].LastOrDefault() ?? Allocate();
                return await SpawnAsync(id, config).ConfigureAwait(false);
            case ("POST", "/swarm/spawn-batch"): return Batch(body);
            case ("POST", "/swarm/kill-all" or "/swarm/clear"):
                _desired = 0;
                var killed = await EndAllAsync().ConfigureAwait(false);
                if (path == "/swarm/kill-all") return Reply.Ok(new { killed, count = killed.Length });
                var cleared = _agents.Count;
                _agents.Clear();
                return Reply.Ok(new { cleared });
            case ("POST", "/swarm/prune"):
                var pruned = await PruneAsync().ConfigureAwait(false);
                return Reply.Ok(new { pruned, remaining = _agents.Count });
            default: return Reply.Error(404, "not found");
        }
    }
}
