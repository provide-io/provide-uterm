//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Defaults;
using Provide.Uterm.Server;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Manager;

public sealed partial class ManagerConfig
{
    public string Host { get; set; } = "127.0.0.1";
    public int Port { get; set; } = 8790;
    public string? AuthToken { get; set; }
    public string AuthTokenEnvVar { get; set; } = ManagerAuth.TokenEnvVar;
    public string AuthWorkerTokenEnvVar { get; set; } = "UTERM_MANAGER_WORKER_TOKEN";
    public bool EnforcePerAgentWorkerToken { get; set; }
    public HashSet<string> PublicPaths { get; set; } = ["/", "/dashboard", "/hijack", "/hijack/", "/hijack/hijack.html"];
    public List<string> PublicPrefixes { get; set; } = ["/static/", "/hijack/assets/"];
    public string LogDir { get; set; } = ".uterm-manager-logs";
    public List<string> CorsOrigins { get; set; } = new() { "http://127.0.0.1:8790" };
}

public sealed partial class AgentRecord
{
    public required string AgentId { get; set; }
    public string WorkerType { get; set; } = "default";
    public string State { get; set; } = "idle";
    public double CreatedAt { get; set; } = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;
    public Dictionary<string, object?> Meta { get; set; } = new();
}

/// <summary>In-memory agent fleet manager.</summary>
public sealed partial class AgentManager
{
    // An agent's name becomes a file name and an argument elsewhere in a fleet.
    [GeneratedRegex(@"^[A-Za-z0-9_][A-Za-z0-9_-]*\z")]
    private static partial Regex AgentIdPattern();

    private readonly ConcurrentDictionary<string, AgentRecord> _agents = new();
    private readonly ConcurrentQueue<Dictionary<string, object?>> _timeseries = new();
    private readonly ManagerConfig _cfg;

    internal event Action? Changed;
    internal void Announce() => Changed?.Invoke();
    internal int Clients;

    public AgentManager(ManagerConfig? cfg = null) => _cfg = cfg ?? new ManagerConfig();

    public ManagerConfig Config => _cfg;

    public Dictionary<string, object?> GetSwarmStatus() => new()
    {
        ["agents"] = _agents.Count,
        ["by_state"] = _agents.Values.GroupBy(a => a.State)
            .ToDictionary(g => g.Key, g => (object)g.Count()),
        ["agent_ids"] = _agents.Keys.OrderBy(k => k, StringComparer.Ordinal).ToList(),
    };

    public AgentRecord Spawn(string workerType = "default", string? agentId = null)
    {
        var id = agentId ?? "agent-" + Guid.NewGuid().ToString("N")[..10];
        if (!AgentIdPattern().IsMatch(id))
        {
            throw new ArgumentException($"Invalid agent id: {PyText.PyRepr(id)}", nameof(agentId));
        }

        _gate.Wait();
        try
        {
            if (_agents.Count >= _cfg.MaxAgents || _agents.ContainsKey(id)) throw new InvalidOperationException("Agent unavailable");
            var rec = new AgentRecord { AgentId = id, WorkerType = workerType, State = "running", Updated = Now };
            _agents[id] = rec;
            _timeseries.Enqueue(new Dictionary<string, object?>
            {
                ["ts"] = rec.CreatedAt,
                ["event"] = "spawn",
                ["agent_id"] = id,
                ["worker_type"] = workerType,
            });
            Announce();
            return rec;
        }
        finally { _gate.Release(); }
    }

    public bool Stop(string agentId)
    {
        if (!_agents.TryGetValue(agentId, out var rec) || rec.ConfigPath != null) return false;
        rec.State = "stopped";
        _timeseries.Enqueue(new Dictionary<string, object?>
        {
            ["ts"] = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0,
            ["event"] = "stop",
            ["agent_id"] = agentId,
        });
        Announce();
        return true;
    }

    public bool Remove(string agentId) => Get(agentId)?.ConfigPath == null && _agents.TryRemove(agentId, out _);

    public AgentRecord? Get(string agentId) => _agents.TryGetValue(agentId, out var r) ? r : null;

    public IReadOnlyList<AgentRecord> List() => _agents.Values.OrderBy(a => a.AgentId, StringComparer.Ordinal).ToList();

    public Dictionary<string, object?> GetTimeseriesInfo() => new()
    {
        ["rows"] = _timeseries.Count,
        ["plugin"] = "memory",
    };

    public IReadOnlyList<Dictionary<string, object?>> GetTimeseriesRecent(int limit = 200)
    {
        var all = _timeseries.ToArray();
        if (limit <= 0) limit = 200;
        return all.TakeLast(limit).ToList();
    }

    public Dictionary<string, object?> GetTimeseriesSummary(int windowMinutes = 120) => new()
    {
        ["window_minutes"] = windowMinutes,
        ["events"] = _timeseries.Count,
        ["agents"] = _agents.Count,
    };
}

/// <summary>HTTP surface for the agent manager (health + swarm routes).</summary>
public sealed partial class ManagerServer : IAsyncDisposable
{
    private readonly AgentManager _manager;
    private WebApplication? _app;
    private bool _onlyHere;
    private HashSet<string> _origins = [];
    private string? _token;
    private string? _workerToken;

    public ManagerServer(AgentManager manager) => _manager = manager;

    /// <summary>
    /// Writes one JSON response. A test seam defaulting to <see cref="WriteJson"/>,
    /// so the handler's fault path (and a 500 that cannot be written either)
    /// can be provoked over a real listener.
    /// </summary>
    internal Func<HttpContext, int, object, Task> WriteResponse { get; set; } = WriteJson;

    /// <summary>Where the settings of the environment are read from.</summary>
    internal Func<string, string?> Getenv { get; init; } = Environment.GetEnvironmentVariable;

    public AgentManager Manager => _manager;
    public string? BaseAddress { get; private set; }

    public async Task StartAsync(CancellationToken cancellationToken = default)
    {
        var cfg = _manager.Config;
        _token = ManagerAuth.TokenFor(cfg, Getenv);
        cfg.Validate();
        _workerToken = Getenv(cfg.AuthWorkerTokenEnvVar)?.Trim();
        _onlyHere = _token is null && !ManagerAuth.OptedOut(Getenv);
        IEnumerable<string> origins = Getenv("UTERM_CORS_ORIGINS") is { Length: > 0 } named
            ? named.Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries)
            : cfg.CorsOrigins;
        _origins = origins.Select(o => o.TrimEnd('/')).Where(o => o.Length != 0).ToHashSet(StringComparer.OrdinalIgnoreCase);
        if (_origins.Count == 0 || _origins.Contains("*")) throw new InvalidOperationException("Manager requires explicit CORS origins.");
        var host = cfg.Host.Equals("localhost", StringComparison.OrdinalIgnoreCase) ? "127.0.0.1" : cfg.Host;
        var address = IPAddress.TryParse(host, out var ip) ? ip : (await Dns.GetHostAddressesAsync(host, cancellationToken).ConfigureAwait(false)).First();
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.WebHost.UseKestrel(k =>
        {
            k.RequestHeaderEncodingSelector = name => name.Equals("Authorization", StringComparison.OrdinalIgnoreCase)
                || name.Equals("X-Api-Token", StringComparison.OrdinalIgnoreCase) ? Encoding.Latin1 : null;
            k.Listen(address, cfg.Port);
        });
        builder.Services.Configure<HostOptions>(options => options.ShutdownTimeout = TimeSpan.FromSeconds(TerminalDefaults.ShutdownLimitS));
        builder.Services.Configure<WebSocketOptions>(TerminalDefaults.ConfigureWebSockets);
        var app = builder.Build();
        _app = app;
        app.UseWebSockets();
        app.UseMiddleware<RequestBodyLimit>();
        app.Run(HandleAsync);
        _manager.Idle += app.Lifetime.StopApplication;
        _manager.Begin(Getenv, _workerToken);
        app.Lifetime.ApplicationStopping.Register(_manager.RequestShutdown);
        await app.StartAsync(cancellationToken).ConfigureAwait(false);
        BaseAddress = app.Urls.Single();
    }

    public async Task StopAsync()
    {
        if (Interlocked.Exchange(ref _app, null) is not { } app) return;
        try { await app.StopAsync().ConfigureAwait(false); }
        finally
        {
            _manager.Idle -= app.Lifetime.StopApplication;
            try { await _manager.CloseAsync().ConfigureAwait(false); }
            finally { await app.DisposeAsync().ConfigureAwait(false); }
        }
    }

    public async ValueTask DisposeAsync() => await StopAsync().ConfigureAwait(false);

    private async Task<bool> AcceptPageAsync(HttpContext ctx)
    {
        var req = ctx.Request;
        var origin = req.Headers.Origin;
        if (origin.Count != 0)
        {
            var page = origin.ToString().TrimEnd('/');
            if (origin.Count != 1 || (!_origins.Contains(page) && !page.Equals($"{req.Scheme}://{req.Host}", StringComparison.OrdinalIgnoreCase)))
            {
                await WriteResponse(ctx, 403, new { error = "origin not allowed" }).ConfigureAwait(false);
                return false;
            }

            var headers = ctx.Response.Headers;
            headers.AccessControlAllowOrigin = origin;
            headers.AccessControlAllowCredentials = "true";
            headers.Vary = "Origin";
        }
        if (_onlyHere && req.Host.Host.ToLowerInvariant() is not ("127.0.0.1" or "localhost" or "[::1]"))
        {
            await WriteResponse(ctx, 403, new { error = "host not allowed" }).ConfigureAwait(false);
            return false;
        }
        if (req.Method == "OPTIONS" && origin.Count != 0 && req.Headers.AccessControlRequestMethod.Count != 0)
        {
            var headers = ctx.Response.Headers;
            headers.AccessControlAllowMethods = "GET, POST, PUT, DELETE, OPTIONS";
            headers.AccessControlAllowHeaders = req.Headers.AccessControlRequestHeaders;
            headers.AccessControlMaxAge = "600";
            await ctx.Response.WriteAsync("OK").ConfigureAwait(false);
            return false;
        }
        return true;
    }

    private static readonly Provide.Telemetry.Logger ManagerLog =
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.manager");

    private async Task HandleAsync(HttpContext ctx)
    {
        try
        {
            if (!await AcceptPageAsync(ctx).ConfigureAwait(false)) return;
            if (ctx.WebSockets.IsWebSocketRequest)
            {
                await SocketAsync(ctx).ConfigureAwait(false);
                return;
            }
            if (!Authorize(ctx))
            {
                await WriteResponse(ctx, 401, new { error = "Unauthorized" }).ConfigureAwait(false);
                return;
            }

            var path = ctx.Request.Path.Value?.TrimEnd('/') ?? "";
            var method = ctx.Request.Method.ToUpperInvariant();

            if (method == "GET" && path is "/health" or "")
            {
                await WriteResponse(ctx, 200, new { status = "ok" }).ConfigureAwait(false);
                return;
            }

            if (path == "/agents" || path.StartsWith("/agent/", StringComparison.Ordinal)
                || path.StartsWith("/swarm/", StringComparison.Ordinal) && !path.StartsWith("/swarm/agents", StringComparison.Ordinal))
            {
                var reply = await _manager.DispatchAsync(ctx.Request, path).ConfigureAwait(false);
                await WriteResponse(ctx, reply.Status, reply.Body).ConfigureAwait(false);
                return;
            }

            if (method == "GET" && path == "/swarm/agents")
            {
                await WriteResponse(ctx, 200, _manager.List()).ConfigureAwait(false);
                return;
            }

            if (method == "POST" && path == "/swarm/agents")
            {
                var body = await ReadBody(ctx).ConfigureAwait(false);
                var workerType = body.TryGetValue("worker_type", out var wt) ? Convert.ToString(wt) ?? "default" : "default";
                AgentRecord rec;
                try { rec = _manager.Spawn(workerType); }
                catch (InvalidOperationException)
                {
                    await WriteResponse(ctx, 429, new { detail = "Agent unavailable" }).ConfigureAwait(false);
                    return;
                }
                await WriteResponse(ctx, 200, rec).ConfigureAwait(false);
                return;
            }

            // The length check keeps "/swarm/agents/stop" (prefix and suffix
            // overlapping, no id between them) out of the id slice below.
            if (method == "POST" && path.StartsWith("/swarm/agents/", StringComparison.Ordinal) && path.EndsWith("/stop", StringComparison.Ordinal)
                && path.Length >= "/swarm/agents/".Length + "/stop".Length)
            {
                var id = path["/swarm/agents/".Length..^"/stop".Length];
                var ok = _manager.Stop(id);
                await WriteResponse(ctx, ok ? 200 : 404, new { ok }).ConfigureAwait(false);
                return;
            }

            if (method == "DELETE" && path.StartsWith("/swarm/agents/", StringComparison.Ordinal))
            {
                var id = path["/swarm/agents/".Length..];
                var ok = _manager.Remove(id);
                await WriteResponse(ctx, ok ? 200 : 404, new { ok }).ConfigureAwait(false);
                return;
            }

            await WriteResponse(ctx, 404, new { detail = "not found" }).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            // Request paths and exception messages can contain private values.
            ManagerLog.Error("manager_request_failed", new Dictionary<string, object?>
            {
                ["method"] = TelemetryMiddleware.Method(ctx.Request.Method),
                ["error.type"] = ex.GetType().Name,
            });
            try { await WriteResponse(ctx, 500, new { detail = "internal error" }).ConfigureAwait(false); }
            catch { /* ignore */ }
        }
    }

    private bool Authorize(HttpContext ctx)
    {
        // A browser asks what it may send before it sends the token.
        if (_token is null || ctx.Request.Method == "OPTIONS") return true;
        var cfg = _manager.Config;
        var path = ctx.Request.Path.Value ?? "";
        if (cfg.PublicPaths.Contains(path) || cfg.PublicPrefixes.Any(p => path.StartsWith(p, StringComparison.Ordinal))) return true;
        return ManagerAuth.Allows(
            ManagerAuth.Presented(ctx.Request.Headers.Authorization, ctx.Request.Headers["X-Api-Token"]),
            _token, ctx.Request.Method, path, _workerToken, _workerToken, cfg.EnforcePerAgentWorkerToken);
    }

    private static async Task<Dictionary<string, object?>> ReadBody(HttpContext ctx)
    {
        using var reader = new StreamReader(ctx.Request.Body, Encoding.UTF8);
        var raw = await reader.ReadToEndAsync().ConfigureAwait(false);
        if (string.IsNullOrWhiteSpace(raw)) return new Dictionary<string, object?>();
        try
        {
            return JsonSerializer.Deserialize<Dictionary<string, object?>>(raw) ?? new Dictionary<string, object?>();
        }
        catch
        {
            return new Dictionary<string, object?>();
        }
    }

    private static async Task WriteJson(HttpContext ctx, int status, object body)
    {
        var json = JsonSerializer.Serialize(body);
        var bytes = Encoding.UTF8.GetBytes(json);
        ctx.Response.StatusCode = status;
        ctx.Response.ContentType = "application/json";
        ctx.Response.ContentLength = bytes.Length;
        await ctx.Response.Body.WriteAsync(bytes).ConfigureAwait(false);

    }
}

/// <summary>CLI entry helpers for uterm-manager.</summary>
public static class ManagerProgram
{
    public static Task<int> RunAsync(string[] args) =>
        RunAsync(args, Environment.GetEnvironmentVariable, Console.Error);

    internal static async Task<int> RunAsync(string[] args, Func<string, string?> getenv, TextWriter errors,
        Action<string>? configureDiagnostics = null)
    {
        if (args.Any(a => a is "-h" or "--help" or "help"))
        {
            Console.WriteLine("uterm-manager — provide-uterm agent fleet manager");
            Console.WriteLine();
            Console.WriteLine("Usage:");
            Console.WriteLine("  uterm-manager [--host HOST] [--port PORT] [--token TOKEN] [--log-level LEVEL]");
            Console.WriteLine("  Levels: trace, debug, info, warn, error, critical (aliases warning, fatal)");
            Console.WriteLine();
            Console.WriteLine("Routes:");
            Console.WriteLine("  GET  /health");
            Console.WriteLine("  GET  /swarm/status");
            Console.WriteLine("  GET  /swarm/agents");
            Console.WriteLine("  POST /swarm/agents");
            Console.WriteLine("  POST /swarm/agents/{id}/stop");
            Console.WriteLine("  DELETE /swarm/agents/{id}");
            Console.WriteLine("  GET  /swarm/timeseries/info");
            Console.WriteLine("  GET  /swarm/timeseries/recent");
            return 0;
        }

        if (args.Any(a => a is "-V" or "--version" or "version"))
        {
            Console.WriteLine(Cli.Root.Version);
            return 0;
        }
        var cfg = new ManagerConfig();
        string? level = null;
        for (var i = 0; i < args.Length; i++)
        {
            if (args[i] == "--once") continue;
            if (args[i] == "--host" && i + 1 < args.Length) cfg.Host = args[++i];
            else if (args[i] == "--port" && i + 1 < args.Length && int.TryParse(args[i + 1], out var p) && p is >= 0 and <= 65535)
            {
                cfg.Port = p;
                i++;
            }
            else if (args[i] == "--log-level")
            {
                level = i + 1 < args.Length ? args[++i].Trim().ToUpperInvariant() : "";
                level = level switch
                {
                    "WARNING" => "WARN",
                    "FATAL" => "CRITICAL",
                    _ => level,
                };
                if (level is not ("TRACE" or "DEBUG" or "INFO" or "WARN" or "ERROR" or "CRITICAL"))
                {
                    await errors.WriteLineAsync("Invalid or missing --log-level").ConfigureAwait(false);
                    return 2;
                }
            }
            else if (args[i] == "--token" && i + 1 < args.Length) cfg.AuthToken = args[++i];
            else
            {
                await errors.WriteLineAsync("Expected --host HOST, --port PORT, --log-level LEVEL or --token TOKEN").ConfigureAwait(false);
                return 2;
            }
        }
        if (level != null) configureDiagnostics?.Invoke(level);
        var manager = new AgentManager(cfg);
        await using var server = new ManagerServer(manager) { Getenv = getenv };
        try
        {
            await server.StartAsync().ConfigureAwait(false);
        }
        catch (Exception refused) when (refused is InvalidOperationException or IOException or System.Net.Sockets.SocketException or ArgumentException)
        {
            await errors.WriteLineAsync(refused.Message).ConfigureAwait(false);
            return 1;
        }

        var log = Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.manager");
        log.Info("swarm_manager_starting");
        // Interactive wait: production blocks on Ctrl-C; tests assign WaitForCancel.
        if (!args.Contains("--once")) await Task.Run(WaitForCancel).ConfigureAwait(false);
        return 0;
    }

    /// <summary>Test hook for the interactive manager wait loop (production: block until Ctrl-C).</summary>
    internal static Action WaitForCancel { get; set; } = Provide.Uterm.Platform.ConsoleCancel.WaitForStop;
}
