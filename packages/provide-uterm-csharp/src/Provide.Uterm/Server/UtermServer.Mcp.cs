//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System;
using System.Collections.Generic;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using StreamJsonRpc;
using Provide.Uterm.Client;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

public sealed partial class UtermServer
{
    private void MapMcpRoutes(WebApplication app)
    {
        // MCP over WebSocket — requires authenticated principal (Bearer header only;
        // query-string tokens are rejected to avoid log/Referer leakage).
        // Hello still advertises mcp_supported per behavior.json (csharp=false) on
        // the browser path; this endpoint remains available for local tooling but
        // is gated the same way as other privileged surfaces.
        app.Map("/mcp", async (HttpContext ctx) =>
        {
            if (!string.IsNullOrEmpty(ctx.Request.Query["token"].ToString()))
            {
                ctx.Response.StatusCode = 400;
                await ctx.Response.WriteAsync("token query parameter is not allowed; use Authorization: Bearer").ConfigureAwait(false);
                return;
            }

            if (!ctx.WebSockets.IsWebSocketRequest)
            {
                ctx.Response.StatusCode = 400;
                return;
            }

            var principal = await Authenticate(ctx).ConfigureAwait(false);
            // Operator+ required (viewer cannot drive MCP hijack tools).
            var role = principal.Roles.Contains("admin") ? "admin"
                : principal.Roles.Contains("operator") ? "operator" : "viewer";
            if (role is "viewer")
            {
                ctx.Response.StatusCode = 403;
                await ctx.Response.WriteAsync("insufficient privileges").ConfigureAwait(false);
                return;
            }

            var token = "";
            if (ctx.Request.Headers.TryGetValue("Authorization", out var authHeader))
            {
                var val = authHeader.ToString();
                if (val.StartsWith("Bearer ", StringComparison.OrdinalIgnoreCase))
                {
                    token = val["Bearer ".Length..].Trim();
                }
            }

            using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
            // PublicBaseUrl is "" (never null) when unset, so test for empty, not null.
            var baseUrl = string.IsNullOrEmpty(_deps.Config.Server.PublicBaseUrl)
                ? $"http://127.0.0.1:{_deps.Config.Server.Port}"
                : _deps.Config.Server.PublicBaseUrl;
            var client = string.IsNullOrEmpty(token) ? new HijackClient(baseUrl) : HijackClient.WithBearer(baseUrl, token);
            var target = new McpToolsTarget(client);

            using var rpc = new JsonRpc(new StreamJsonRpc.WebSocketMessageHandler(ws, new SystemTextJsonFormatter()), target);
            rpc.StartListening();
            await rpc.Completion.ConfigureAwait(false);
        });
    }
}

public sealed class McpToolsTarget
{
    private readonly HijackClient _client;

    public McpToolsTarget(HijackClient client)
    {
        _client = client;
    }

    [JsonRpcMethod("tools/list")]
    public object ListTools()
    {
        return new
        {
            tools = new object[]
            {
                new {
                    name = "hijack_begin",
                    description = "Acquire a lease-based hijack session for a running worker.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            lease_s = new { type = "integer", @default = 90 },
                            owner = new { type = "string", @default = "operator" }
                        },
                        required = new[] { "worker_id" }
                    }
                },
                new {
                    name = "hijack_heartbeat",
                    description = "Extend a hijack lease.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            hijack_id = new { type = "string" },
                            lease_s = new { type = "integer", @default = 90 }
                        },
                        required = new[] { "worker_id", "hijack_id" }
                    }
                },
                new {
                    name = "hijack_read",
                    description = "Read snapshot or events from an active hijack session.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            hijack_id = new { type = "string" },
                            mode = new { type = "string", @default = "snapshot" },
                            output = new { type = "string", @default = "text" },
                            wait_ms = new { type = "integer", @default = 1500 },
                            after_seq = new { type = "integer", @default = 0 },
                            limit = new { type = "integer", @default = 200 },
                            tail_lines = new { type = "integer" }
                        },
                        required = new[] { "worker_id", "hijack_id" }
                    }
                },
                new {
                    name = "hijack_send",
                    description = "Send input to a hijacked worker, optionally guarded by prompt/regex. success means the keys were typed. "
                        + "Keys that are held for approval or kept until the line is complete are not, and status and message say so.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            hijack_id = new { type = "string" },
                            keys = new { type = "string" },
                            expect_prompt_id = new { type = "string" },
                            expect_regex = new { type = "string" },
                            timeout_ms = new { type = "integer", @default = 2000 },
                            poll_interval_ms = new { type = "integer", @default = 120 }
                        },
                        required = new[] { "worker_id", "hijack_id", "keys" }
                    }
                },
                new {
                    name = "hijack_step",
                    description = "Single-step a hijacked worker loop.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            hijack_id = new { type = "string" }
                        },
                        required = new[] { "worker_id", "hijack_id" }
                    }
                },
                new {
                    name = "hijack_release",
                    description = "Release hijack session and resume worker automation.",
                    inputSchema = new {
                        type = "object",
                        properties = new {
                            worker_id = new { type = "string" },
                            hijack_id = new { type = "string" }
                        },
                        required = new[] { "worker_id", "hijack_id" }
                    }
                }
            }
        };
    }

    [JsonRpcMethod("tools/call")]
    public async Task<object> CallTool(string name, JsonElement arguments, CancellationToken ct)
    {
        Dictionary<string, object?> result;
        try
        {
            result = await RunToolAsync(name, new ToolArguments(arguments), ct).ConfigureAwait(false);
        }
        catch (InputNotTypedException ex) when (NotTyped.TryGetValue(ex.Status, out var message))
        {
            result = Result(false, (Dictionary<string, object?>)ex.Body!);
            result["message"] = message;
        }
        catch (ApiException ex)
        {
            result = Result(false, ex.Body as Dictionary<string, object?> ?? new() { ["raw"] = ex.Body ?? "" });
        }
        catch (Exception ex)
        {
            result = Result(false, new() { ["error"] = ex.Message });
        }

        var content = new[] { new { type = "text", text = JsonSerializer.Serialize(result) } };
        return result["success"] is true ? new { content } : new { content, isError = true };
    }

    private static readonly Dictionary<string, string> NotTyped = new()
    {
        ["approval_required"] = "Not typed: the command waits for approval. Do not send it again; "
            + "it is typed when it is approved, and no other keys are taken until that is decided.",
        ["buffered"] = "Not typed yet: the server keeps the keys until the line is complete. "
            + "Send the rest of it, ending with a carriage return.",
    };

    private async Task<Dictionary<string, object?>> RunToolAsync(string name, ToolArguments args, CancellationToken ct)
    {
        var workerId = args.Text("worker_id") ?? "";
        var hijackId = args.Text("hijack_id") ?? "";
        if (name == "hijack_begin")
        {
            return McpGuards.RejectBadIds((workerId, "worker_id")) ?? Result(true, await _client.Acquire(
                workerId, args.Text("owner") ?? "operator", args.Number("lease_s") ?? 90, ct).ConfigureAwait(false));
        }

        if (name is not ("hijack_heartbeat" or "hijack_read" or "hijack_send" or "hijack_step" or "hijack_release"))
        {
            throw new ArgumentException($"Unknown tool: {name}");
        }

        if (McpGuards.RejectBadIds((workerId, "worker_id"), (hijackId, "hijack_id")) is { } badId)
        {
            return badId;
        }

        switch (name)
        {
            case "hijack_heartbeat":
                return Result(true, await _client.Heartbeat(
                    workerId, hijackId, args.Number("lease_s") ?? 90, ct).ConfigureAwait(false));
            case "hijack_read" when args.Text("mode") == "events":
                return Result(true, await _client.Events(
                    workerId, hijackId, args.Number("after_seq") ?? 0, args.Number("limit") ?? 200, ct).ConfigureAwait(false));
            case "hijack_read":
                var read = Result(true, await _client.Snapshot(
                    workerId, hijackId, args.Number("wait_ms") ?? 1500, ct).ConfigureAwait(false));
                if (read.GetValueOrDefault("snapshot") is Dictionary<string, object?> { Count: > 0 } snapshot)
                {
                    read["snapshot"] = McpGuards.CleanSnapshot(
                        snapshot, args.Text("output") ?? "text", args.Number("tail_lines"));
                }

                return read;
            case "hijack_send":
                var expectRegex = args.Text("expect_regex");
                return McpGuards.RejectBadPattern(expectRegex) ?? Result(true, await _client.Send(
                    workerId,
                    hijackId,
                    Sanitizer.KeystrokeSanitizer.PrepareKeystrokes(args.Text("keys") ?? ""),
                    args.Text("expect_prompt_id"),
                    expectRegex,
                    args.Number("timeout_ms") ?? 2000,
                    args.Number("poll_interval_ms") ?? 120,
                    ct).ConfigureAwait(false));
            case "hijack_step":
                return Result(true, await _client.Step(workerId, hijackId, ct).ConfigureAwait(false));
            default:
                return Result(true, await _client.Release(workerId, hijackId, ct).ConfigureAwait(false));
        }
    }

    private static Dictionary<string, object?> Result(bool ok, Dictionary<string, object?> data)
    {
        var result = new Dictionary<string, object?> { ["success"] = ok };
        foreach (var (key, value) in data)
        {
            result[key] = value;
        }

        return result;
    }

    /// <summary>A tool call's arguments, where one that is null is one not given.</summary>
    private readonly record struct ToolArguments(JsonElement Arguments)
    {
        public string? Text(string name) => Given(name)?.GetString();

        public int? Number(string name) => Given(name)?.GetInt32();

        private JsonElement? Given(string name) =>
            Arguments.TryGetProperty(name, out var value) && value.ValueKind != JsonValueKind.Null ? value : null;
    }
}
