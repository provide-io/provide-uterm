//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Manager;

/// <summary>Calls the manager's fifteen fleet tools using its HTTP API.</summary>
public sealed class ManagerTools : IDisposable
{
    private readonly Uri _manager;
    private readonly HttpClient _http;
    private readonly string? _token;
    private readonly EgressProxy? _proxy;
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(20);

    public ManagerTools(Uri manager, string? token = null, EgressProxy? proxy = null)
    {
        if (!manager.IsAbsoluteUri || manager.Scheme is not ("http" or "https") || manager.UserInfo != "" ||
            manager.AbsolutePath != "/" || manager.Query != "" || manager.Fragment != "")
            throw new ArgumentException("Expected a manager origin", nameof(manager));
        _manager = manager;
        _token = token;
        _proxy = proxy;
        _http = new HttpClient(PinnedHttp.CreateHandler(Timeout, proxy));
    }

    public void Dispose() => _http.Dispose();

    private static readonly Dictionary<string, (HttpMethod Method, string Path, string Failure)> Tools = new()
    {
        ["swarm_status"] = (HttpMethod.Get, "/swarm/status", "get swarm status"),
        ["swarm_spawn_batch"] = (HttpMethod.Post, "/swarm/spawn-batch", "spawn batch"),
        ["swarm_pause"] = (HttpMethod.Post, "/swarm/pause", "pause swarm"),
        ["swarm_resume"] = (HttpMethod.Post, "/swarm/resume", "resume swarm"),
        ["swarm_kill_all"] = (HttpMethod.Post, "/swarm/kill-all", "kill all"),
        ["swarm_clear"] = (HttpMethod.Post, "/swarm/clear", "clear swarm"),
        ["swarm_prune"] = (HttpMethod.Post, "/swarm/prune", "prune"),
        ["swarm_set_desired"] = (HttpMethod.Post, "/swarm/desired", "set desired"),
        ["agent_list"] = (HttpMethod.Get, "/agents", "list agents"),
        ["agent_status"] = (HttpMethod.Get, "/agent/{id}/status", "get status"),
        ["agent_kill"] = (HttpMethod.Delete, "/agent/{id}", "kill agent"),
        ["agent_pause"] = (HttpMethod.Post, "/agent/{id}/pause", "pause agent"),
        ["agent_resume"] = (HttpMethod.Post, "/agent/{id}/resume", "resume agent"),
        ["agent_restart"] = (HttpMethod.Post, "/agent/{id}/restart", "restart agent"),
        ["agent_events"] = (HttpMethod.Get, "/agent/{id}/events", "get events"),
    };

    public static IReadOnlyCollection<string> Names => Tools.Keys;

    internal HttpRequestMessage Request(string tool, JsonObject args)
    {
        var (method, path, _) = Tools[tool];
        if (path.Contains("{id}", StringComparison.Ordinal))
        {
            var id = args["agent_id"]?.GetValue<string>();
            if (id is null or "" or "." or "..") throw new ArgumentException("Missing or invalid agent_id", nameof(args));
            path = path.Replace("{id}", Uri.EscapeDataString(id), StringComparison.Ordinal);
        }
        if (tool == "agent_list" && args["state"]?.ToString() is { Length: > 0 } state) path += "?state=" + WebUtility.UrlEncode(state);
        JsonObject? body = tool switch
        {
            "swarm_set_desired" => new() { ["count"] = args["count"]?.DeepClone() },
            "swarm_spawn_batch" => new()
            {
                ["config_paths"] = args["config_paths"]?.DeepClone(),
                ["group_size"] = args["group_size"]?.DeepClone() ?? 5,
                ["group_delay"] = args["group_delay"]?.DeepClone() ?? 12,
                ["name_style"] = args["name_style"]?.DeepClone() ?? "random",
                ["name_base"] = args["name_base"]?.DeepClone() ?? "",
            },
            _ => null,
        };
        var request = new HttpRequestMessage(method, new Uri(_manager, path));
        if (!string.IsNullOrEmpty(_token)) request.Headers.Authorization = new("Bearer", _token);
        if (body != null) request.Content = new StringContent(body.ToJsonString(), Encoding.UTF8, "application/json");
        return request;
    }

    public async Task<JsonObject> CallAsync(string tool, JsonObject args, CancellationToken cancellationToken = default)
    {
        if (!Tools.TryGetValue(tool, out var entry)) throw new ArgumentException("Unknown manager tool", nameof(tool));
        using var request = Request(tool, args);
        try
        {
            var answer = await PinnedHttp.SendCheckedAsync(_http, request, _proxy, Timeout, cancellationToken).ConfigureAwait(false);
            if (answer.Status is >= 300 and < 400) return new JsonObject { ["error"] = $"redirect refused: HTTP {answer.Status}" };
            var content = JsonNode.Parse(answer.Body);
            if (answer.Status is >= 200 and < 300) return content as JsonObject ?? new JsonObject { ["value"] = content };
            if (content is JsonObject doc && doc["error"] is { } why) return new JsonObject { ["error"] = why.DeepClone() };
        }
        catch (Exception e) when (e is TimeoutException or HttpRequestException or JsonException or InvalidOperationException) { }
        return new JsonObject { ["error"] = "Failed to " + entry.Failure };
    }
}
