//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json.Nodes;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Manager;

internal sealed record Reply(int Status, object Body)
{
    public static Reply Ok(object body) => new(200, body);
    public static Reply Error(int code, string error) => new(code, new { error });
}

public sealed partial class AgentRecord
{
    internal JsonObject Fields { get; set; } = new()
    {
        ["session_id"] = null, ["pid"] = null, ["config"] = null, ["started_at"] = null, ["stopped_at"] = null,
        ["completed_at"] = null, ["last_update_time"] = 0d, ["error_message"] = null, ["error_type"] = null,
        ["error_timestamp"] = null, ["exit_reason"] = null, ["last_action"] = null, ["last_action_time"] = null,
        ["status_reported_at"] = null, ["recent_actions"] = new JsonArray(), ["is_hijacked"] = false,
        ["hijacked_by"] = null, ["hijacked_at"] = null, ["paused"] = false, ["respawned_from"] = null,
        ["manager_command_history"] = new JsonArray(), ["pending_command_type"] = null,
        ["pending_command_payload"] = new JsonObject(), ["pending_command_seq"] = 0L,
    };

    internal bool Active => State is "running" or "blocked" or "recovering";
    internal bool Finished => State is "stopped" or "completed" or "error";
    internal string? ConfigPath => (string?)Fields["config"];
    internal bool Paused { get => (bool)Fields["paused"]!; set => Fields["paused"] = value; }
    internal double Updated { get => (double)Fields["last_update_time"]!; set => Fields["last_update_time"] = value; }
    internal JsonObject Snapshot()
    {
        var result = Fields.DeepClone().AsObject();
        result["agent_id"] = AgentId;
        result["state"] = State;
        return result;
    }

    private JsonArray History => Fields["manager_command_history"]!.AsArray();
    private long Pending => (long)Fields["pending_command_seq"]!;
    private JsonObject? Waiting => Pending == 0 ? null : new JsonObject
    {
        ["seq"] = Pending, ["type"] = Fields["pending_command_type"]?.DeepClone(),
        ["payload"] = Fields["pending_command_payload"]?.DeepClone(),
    };

    internal void Drop()
    {
        Fields["pending_command_seq"] = 0L;
        Fields["pending_command_type"] = null;
        Fields["pending_command_payload"] = new JsonObject();
    }

    private void Mark(string state)
    {
        var previous = History[^1]!;
        previous["status"] = state;
        previous["updated_at"] = AgentManager.Now;
        Drop();
    }

    private Reply Action(string action, object result, bool queued, bool applied) =>
        Reply.Ok(new { agent_id = AgentId, action, source = queued ? "worker_queue" : "manager", applied, queued, result, state = State });

    internal Reply Cancel()
    {
        if (Waiting is not { } command) return Action("cancel_command", new { cancelled = false, reason = "no_pending_command" }, false, false);
        command["cancelled_reason"] = "operator_cancelled";
        History[^1]!["cancelled_reason"] = "operator_cancelled";
        Mark("cancelled");
        return Action("cancel_command", new { cancelled = true, cancelled_command = command }, false, true);
    }

    internal Reply Queue(string action, JsonObject payload)
    {
        var next = History.Count == 0 ? 1L : checked((long)History[^1]!["seq"]! + 1);
        long? replaces = Pending == 0 ? null : Pending;
        if (replaces.HasValue)
        {
            History[^1]!["replaced_by"] = next;
            Mark("replaced");
        }
        Fields["pending_command_seq"] = next;
        Fields["pending_command_type"] = action;
        Fields["pending_command_payload"] = payload.DeepClone();
        var command = Waiting!;
        command["replaces"] = replaces;
        var row = command.DeepClone().AsObject();
        row["queued_at"] = AgentManager.Now;
        row["updated_at"] = row["queued_at"]!.DeepClone();
        row["status"] = "queued";
        row["cancelled_reason"] = null;
        row["replaced_by"] = null;
        History.Add(row);
        if (History.Count > 25) History.RemoveAt(0);
        var shown = payload.DeepClone().AsObject();
        if (action is "pause" or "resume") shown["paused"] = Paused;
        shown["queued_command"] = command;
        return Action(action, shown, true, false);
    }

    private static readonly string[] Authority =
        ["config", "hijacked_at", "hijacked_by", "is_hijacked", "manager_command_history", "paused",
         "pending_command_payload", "pending_command_seq", "pending_command_type"];

    internal Reply Report(JsonObject body, bool register, bool created, bool paused)
    {
        var denied = Authority.Where(body.ContainsKey).Select(x => PyText.PyRepr(x)).ToList();
        if (register && denied.Count > 0)
            return Reply.Error(422, $"register may not set operator-authority fields: [{string.Join(", ", denied)}]");
        if (body.ToJsonString().Length > 1024 * 1024) return Reply.Error(422, "agent status is too large");
        foreach (var (key, value) in body)
        {
            if (value is null) continue;
            var valid = key switch
            {
                "state" or "session_id" or "error_message" or "error_type" or "last_action" or "exit_reason" or "respawned_from"
                    => value.GetValueKind() == System.Text.Json.JsonValueKind.String,
                "started_at" or "stopped_at" or "completed_at" or "reported_at" or "status_reported_at" or "last_action_time" or "error_timestamp"
                    => value is JsonValue n && n.TryGetValue<double>(out var number) && double.IsFinite(number),
                "last_manager_command_seq" or "pid" => value is JsonValue i && i.TryGetValue<long>(out _),
                "recent_actions" => value is JsonArray a && a.All(item => item is JsonObject),
                _ => true,
            };
            if (!valid) return Reply.Error(422, "invalid agent status");
        }
        if (!register)
        {
            if (Pending > 0 && (long?)body["last_manager_command_seq"] == Pending) Mark("acknowledged");
            if ((double?)body["reported_at"] is > 0 and var at)
            {
                if (at < (double?)Fields["status_reported_at"]) return Reply.Ok(new { ok = true, ignored = "stale_report" });
                Fields["status_reported_at"] = at;
            }
        }
        if (body["state"] is { } state) State = state.GetValue<string>();
        if ((long?)body["pid"] is > 0 and <= int.MaxValue and var pid) Fields["pid"] = pid;
        if (body["recent_actions"] is { } actions) Fields["recent_actions"] = actions.DeepClone();
        foreach (var field in new[] { "started_at", "stopped_at", "last_action", "last_action_time", "error_message", "error_type", "error_timestamp", "exit_reason" })
            if (body.TryGetPropertyValue(field, out var value)) Fields[field] = value?.DeepClone();
        Updated = AgentManager.Now;
        if (register)
        {
            Fields["session_id"] = (string?)body["session_id"] is { Length: > 0 } id ? id : (string?)Fields["session_id"] ?? AgentId;
            foreach (var field in new[] { "completed_at", "respawned_from", "status_reported_at", "activity_context" })
                if (body.TryGetPropertyValue(field, out var value)) Fields[field] = value?.DeepClone();
            return Reply.Ok(new { ok = true, created });
        }
        var reply = new JsonObject { ["ok"] = true, ["paused"] = paused || Paused };
        if (Waiting is { } waiting) reply["manager_command"] = waiting;
        return Reply.Ok(reply);
    }

    internal Reply Events()
    {
        var events = new List<JsonObject>();
        foreach (var item in Fields["recent_actions"]!.AsArray().OfType<JsonObject>())
        {
            var happened = new JsonObject { ["type"] = "action", ["timestamp"] = AgentManager.Number(item["time"]) ?? 0 };
            foreach (var field in new[] { "sector", "result", "details", "action" }) happened[field] = item[field]?.DeepClone();
            happened["action"] ??= "UNKNOWN";
            events.Add(happened);
        }
        if (Fields["error_timestamp"] is { } time)
            events.Add(new JsonObject { ["timestamp"] = time.DeepClone(), ["type"] = "error", ["state"] = State,
                ["error_message"] = Fields["error_message"]?.DeepClone(), ["error_type"] = Fields["error_type"]?.DeepClone() });
        if (Updated > 0 && Fields["recent_actions"]!.AsArray().Count == 0)
            events.Add(new JsonObject { ["timestamp"] = Updated, ["type"] = "status_update", ["state"] = State });
        return Reply.Ok(new { agent_id = AgentId, state = State, events = events.OrderByDescending(e => (double)e["timestamp"]!).Take(50) });
    }
}
