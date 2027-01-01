//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.DeckMux;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>Dependency bundle for constructing a <see cref="UtermServer"/>.</summary>
public sealed class ServerDeps
{
    public required TermHub Hub { get; init; }
    public required IAuthenticator Auth { get; init; }
    public required AuthorizationService Authz { get; init; }
    public required UtermServerConfig Config { get; init; }
    public required ISessionRegistry Registry { get; init; }
    public IGraphicalTargetRegistry GraphicalTargets { get; init; } = new InMemoryGraphicalTargetRegistry();
    public string Version { get; init; } = PackageVersion.Current;
    public IClock? Clock { get; init; }
    /// <summary>Backs /api/sessions/{id}/recording routes. Defaults to <see cref="NullStore"/>.</summary>
    public IRecordingStore? Recording { get; init; }
    /// <summary>Session webhooks (register/list/delete). Default constructed when null.</summary>
    public WebhookManager? Webhooks { get; init; }
    /// <summary>Fan-out controller. Lazy-built against Hub when null.</summary>
    public Fanout.Controller? Fanout { get; init; }
    /// <summary>Tunnel token/invite store for /api/tunnels host lifecycle.</summary>
    public Tunnel.MemoryTunnelStore? TunnelStore { get; init; }
    /// <summary>Connection profiles store.</summary>
    public IProfileStore? Profiles { get; init; }
    /// <summary>Server metrics counters.</summary>
    public ServerMetrics Metrics { get; init; } = new();
    /// <summary>Where audited actions go.</summary>
    public Audit.AuditTrail Audit { get; init; } = new();
    /// <summary>Keeps the head of the audit chain across restarts. It has to be open.</summary>
    public ControlPlane.IEngine ControlPlane { get; init; } = new ControlPlane.MemoryEngine();
    /// <summary>API key registry (admin /api/keys).</summary>
    public ApiKeyStore? ApiKeys { get; init; }
    /// <summary>Optional path to built frontend assets (SPA hosting).</summary>
    public string? FrontendDir { get; init; }
    /// <summary>Optional one-time loopback login ticket store (defaults to a fresh 120s/256-entry store).</summary>
    public LoginTicketStore? LoginTickets { get; init; }
    /// <summary>
    /// Approval-sweep cadence. Null keeps Go's 30s; zero or less disables the
    /// sweep. Internal because it exists to make the sweep observable in a test
    /// rather than to be configured in production.
    /// </summary>
    internal TimeSpan? ApprovalSweepInterval { get; init; }

    /// <summary>How often old recordings are looked for. Null is the 300 s of the reference.</summary>
    internal TimeSpan? RecordingSweepInterval { get; init; }

    /// <summary>Internal deterministic seam for post-registration setup-failure tests.</summary>
    internal Func<Task>? BrowserSetupHook { get; init; }
    /// <summary>Internal deterministic seam observing consumed WebSocket fragments.</summary>
    internal Action<string, int, bool>? WebSocketFragmentObserved { get; init; }
}

/// <summary>
/// ASP.NET Core Minimal API host for health, sessions, hijack REST, and browser WS.
/// </summary>
public sealed partial class UtermServer : IAsyncDisposable
{
    private static readonly Regex SafeId = new(@"^[A-Za-z0-9._-]+\z", RegexOptions.Compiled);
    private static readonly Regex HijackIdPattern = new(@"^[0-9a-f-]{1,64}\z", RegexOptions.Compiled);
    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = System.Text.Json.Serialization.JsonIgnoreCondition.WhenWritingNull,

        // What came from outside may stand a few levels further in, in an answer.
        MaxDepth = 2 * ControlChannel.JsonNesting.MaxDepth,
    };

    private readonly ServerDeps _deps;
    private readonly IClock _clock;
    private readonly IRecordingStore _recording;
    private readonly double _startTime;
    private volatile bool _ready;
    private WebApplication? _app;
    private Task? _runTask;

    private readonly ResumeTokenStore _resumeTokens;
    private readonly LoginTicketStore _loginTickets;
    private readonly object _resumeGate = new();

    // When each session of the configuration was made, which this server did as it began.
    private readonly Dictionary<string, string> _configuredAt;
    private readonly Dictionary<object, string> _browserResumeTokens = new();
    private readonly DeckMuxPresence _deckMux;
    private readonly HttpClient? _ushellWeb;
    private readonly Action<int, bool>? _browserFragmentObserved;
    private readonly Action<int, bool>? _workerFragmentObserved;
    private readonly Action<int, bool>? _tunnelFragmentObserved;

    public UtermServer(ServerDeps deps)
    {
        _deps = deps;
        _clock = deps.Clock ?? new RealClock();
        _recording = deps.Recording ?? new NullStore();
        _startTime = _clock.Wall();
        _loginTickets = deps.LoginTickets ?? new LoginTicketStore(clock: _clock);
        _resumeTokens = new ResumeTokenStore(_clock, kept: deps.ControlPlane.Capabilities().Durable ? deps.ControlPlane : null);
        var configured = deps.Config.Sessions.Select(session => session.SessionId).ToHashSet(StringComparer.Ordinal);
        _configuredAt = deps.Registry.ListWithDefinitions().Select(item => item.Status!).Where(status => configured.Contains(status.SessionId))
            .ToDictionary(status => status.SessionId, status => status.CreatedAt, StringComparer.Ordinal);
        _deckMux = new DeckMuxPresence(new HubDeckMuxBroadcaster(_deps.Hub))
        {
            Options = id =>
            {
                _deps.Registry.TryGetDefinition(id, out var session);
                var options = new Dictionary<string, object?>
                {
                    ["auto_transfer_idle_s"] = session?.AutoTransferIdleS ?? 30,
                    ["keystroke_queue"] = session?.KeystrokeQueue ?? "display",
                };
                if (session != null) options["keystroke_replay_confirm"] = session.KeystrokeReplayConfirm;
                return options;
            },
        };
        _ushellWeb = UshellWebGuard.ClientFor(deps.Config.Security);
        _visits = WatchOver();
        if (deps.Config.Auth.Gateways.Count > 0)
        {
            _gateways = new GatewayLogins(deps.Config, deps.ControlPlane, _clock, deps.Audit, TenantOf, deps.Hub.Log);
        }

        deps.Hub.DecidesApproval = DecidesApproval;
        deps.Hub.TenantOf = TenantOf;
        if (deps.WebSocketFragmentObserved is { } fragmentObserved)
        {
            _browserFragmentObserved = (count, final) => fragmentObserved("browser", count, final);
            _workerFragmentObserved = (count, final) => fragmentObserved("worker", count, final);
            _tunnelFragmentObserved = (count, final) => fragmentObserved("tunnel", count, final);
        }
        _lazyFanout = new Lazy<Fanout.Controller>(
            CreateDefaultFanout,
            System.Threading.LazyThreadSafetyMode.ExecutionAndPublication);
        deps.Hub.Conn.ConfigureWorkerOfflineMarker(workerId => MarkWorker(workerId, isOnline: false));
    }

    private sealed class HubDeckMuxBroadcaster : IDeckMuxBroadcaster
    {
        private readonly TermHub _hub;
        public HubDeckMuxBroadcaster(TermHub hub) => _hub = hub;
        public Task BroadcastAsync(string workerId, Dictionary<string, object?> msg, CancellationToken ct = default) =>
            _hub.Conn.BroadcastToBrowsersAsync(workerId, msg, ct);
    }

    /// <summary>Make <paramref name="token"/> the one that brings a connection back, and end the one before.</summary>
    private async Task BindResumeTokenAsync(object connection, string token)
    {
        string? previous;
        lock (_resumeGate)
        {
            _browserResumeTokens.Remove(connection, out previous);
            _browserResumeTokens[connection] = token;
        }

        if (previous is not null) await _resumeTokens.RevokeAsync(previous).ConfigureAwait(false);
    }

    private string? CurrentResumeToken(object connection)
    {
        lock (_resumeGate)
        {
            return _browserResumeTokens.GetValueOrDefault(connection);
        }
    }

    private async Task FinishResumeTokenAsync(object connection, long? ownershipVersion)
    {
        string? token;
        lock (_resumeGate)
        {
            _browserResumeTokens.Remove(connection, out token);
        }

        if (token is null) return;
        try
        {
            await _resumeTokens.MarkDisconnectedAsync(token, ownershipVersion).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            // It holds until the next restart, and whoever left is to be cleaned up after in any case.
            _deps.Hub.Log("error", $"resume_token_not_kept error={error.Message}");
        }
    }

    /// <summary>The graphical-target registry this server was built with.
    /// Exposed for tests that assert which backend the factory selected.</summary>
    internal IGraphicalTargetRegistry GraphicalTargets => _deps.GraphicalTargets;

    /// <summary>The hub this server was built with.
    /// Exposed so a test can assert what the factory wired onto it — a callback
    /// the factory forgets is invisible from outside.</summary>
    internal TermHub HubForTests => _deps.Hub;

    /// <summary>Test introspection for the definition of a session, which no route answers with.</summary>
    internal ISessionRegistry RegistryForTests => _deps.Registry;
    internal ApiKeyStore ApiKeysForTests => EnsureApiKeys();
    /// <summary>The login ticket store this server was built with.</summary>
    internal LoginTicketStore LoginTicketStore => _loginTickets;

    /// <summary>The metric sink this server was built with, for the same reason.</summary>

    private void MapRoutes(WebApplication app)
    {
        app.MapGet("/api/health", HandleHealth).AllowAnonymous();
        app.MapGet("/api/durability/capabilities", (Delegate)HandleDurability);
        app.MapGet("/healthz", () => Results.Json(new { status = "ok" })).AllowAnonymous();
        app.MapGet("/readyz", () => _ready
            ? Results.Json(new { status = "ready" })
            : Results.Json(new { status = "not_ready" }, statusCode: 503)).AllowAnonymous();

        app.MapGet("/api/metrics", () => Results.Json(new { metrics = _deps.Metrics.GetSnapshot() }, JsonOpts));

        app.MapGet("/api/metrics/prometheus", () =>
        {
            var lines = new List<string>();
            var snap = _deps.Metrics.GetSnapshot();
            foreach (var kv in snap.OrderBy(x => x.Key))
            {
                lines.Add($"# TYPE {kv.Key} counter");
                lines.Add($"{kv.Key} {kv.Value}");
            }
            var body = string.Join("\n", lines) + (lines.Count > 0 ? "\n" : "");
            return Results.Text(body, "text/plain; version=0.0.4; charset=utf-8");
        });

        app.MapGet("/api/sessions", (Delegate)HandleListSessions);

        app.MapGet("/api/sessions/{sessionId}", async (HttpContext ctx, string sessionId) =>
        {
            var p = await Authenticate(ctx).ConfigureAwait(false);
            if (!TryKnownSession(p, sessionId, out var def)) return UnknownSession(sessionId);

            if (!_deps.Authz.CanReadSession(p, def))
            {
                return DetailError(403, "insufficient privileges");
            }

            var item = _deps.Registry.ListWithDefinitions().FirstOrDefault(i => i.Definition?.SessionId == sessionId);
            return Results.Json(RecordFor(p, def, item?.Status ?? new SessionStatus
            {
                SessionId = def.SessionId,
                DisplayName = def.DisplayName,
                ConnectorType = def.ConnectorType,
                Visibility = def.Visibility,
                Owner = def.Owner,
                TenantId = def.TenantId,
            }), JsonOpts);
        });

        app.MapPost("/api/sessions", (Delegate)HandleCreateSession);

        app.MapDelete("/api/sessions/{sessionId}", async (HttpContext ctx, string sessionId) =>
        {
            var p = await Authenticate(ctx).ConfigureAwait(false);
            if (!TryKnownSession(p, sessionId, out var def)) return UnknownSession(sessionId);

            if (!_deps.Authz.CanMutateSession(p, def, "session.control.delete"))
            {
                return DetailError(403, "insufficient privileges");
            }

            await DeleteSessionAsync(sessionId).ConfigureAwait(false);
            Audit(ctx, "session.delete", p, sessionId, def.TenantId);
            return Results.Json(new { ok = true }, JsonOpts);
        });

        // Thin recording surface (Python/Go parity): annotate + meta/entries/download
        app.MapPost("/api/sessions/{sessionId}/annotate", HandleAnnotateSession);
        app.MapGet("/api/sessions/{sessionId}/recording", HandleRecordingMeta);
        app.MapGet("/api/sessions/{sessionId}/recording/entries", HandleRecordingEntries);
        app.MapGet("/api/sessions/{sessionId}/recording/download", HandleRecordingDownload);

        // Session lifecycle control plane (Go routes_sessions_control)
        MapSessionControlRoutes(app);
        // Share-viewer revocation (Go routes_viewers)
        MapViewerRoutes(app);
        MapPreviousSessionRoutes(app);
        MapGatewayRoutes(app);
        // Session webhooks (Go routes_webhooks)
        MapWebhookRoutes(app);
        // Fan-out groups (Go routes_fanout)
        MapFanoutRoutes(app);
        // Host REST residual: profiles, keys, approvals, metrics, posture, sessions extras
        MapHostRestRoutes(app);
        // One-time loopback login ticket routes (/auth/ticket)
        MapLoginTicketRoutes(app);
        // SPA / static UI (Python frontend-dir parity)
        MapStaticUi(app);

        // Hijack REST surface
        app.MapPost("/worker/{workerId}/hijack/acquire", HandleHijackAcquire);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/heartbeat", HandleHijackHeartbeat);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/send", HandleHijackSend);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/step", HandleHijackStep);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/release", HandleHijackRelease);
        app.MapGet("/worker/{workerId}/hijack/{hijackId}/snapshot", HandleHijackSnapshot)
            .WithMetadata(new OpenDoor(Door.Reader)).AddEndpointFilter(WhileLetInAsync);
        app.MapGet("/worker/{workerId}/hijack/{hijackId}/events", HandleHijackEvents);
        app.MapPost("/worker/{workerId}/input_mode", HandleInputMode);
        app.MapPost("/worker/{workerId}/disconnect_worker", HandleDisconnectWorker);

        // GUI REST (Go-compatible paths; memory attach for deterministic fixtures)
        app.MapPost("/worker/{workerId}/gui/attach", HandleGuiAttach);
        app.MapGet("/worker/{workerId}/hijack/{hijackId}/gui/screenshot", HandleGuiScreenshot);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/gui/click", HandleGuiClick);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/gui/type", HandleGuiType);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/gui/key", HandleGuiKey);
        app.MapPost("/worker/{workerId}/hijack/{hijackId}/gui/drag", HandleGuiDrag);
        // Human VNC WebSocket relay (RFB input filter + lease policy)
        MapHumanVncRoutes(app);

        app.MapGet("/api/graphical-targets", (Delegate)HandleListGraphicalTargets);
        app.MapGet("/api/graphical-targets/{targetId}", HandleGetGraphicalTarget);
        app.MapPost("/api/graphical-targets", (Delegate)HandleCreateGraphicalTarget);
        app.MapPut("/api/graphical-targets/{targetId}", HandleUpdateGraphicalTarget);
        app.MapDelete("/api/graphical-targets/{targetId}", HandleDeleteGraphicalTarget);
        
        MapMcpRoutes(app);

        // Browser / worker WebSockets with DLE/STX control channel
        // Path shape matches Python/Go: terminal channel is /term on the worker id.
        app.Map("/ws/browser/{workerId}/term", HandleBrowserWs).AllowAnonymous().WithMetadata(new OpenDoor(Door.Terminal));
        app.Map("/ws/worker/{workerId}/term", HandleWorkerWs).AllowAnonymous();
        // Binary tunnel + inspect page (Python register_tunnel_routes + inspect_page_html).
        MapTunnelRoutes(app);
    }

    private bool ExternalSession(string id) =>
        _deps.Registry.TryGetDefinition(id, out var definition) && definition.ConnectorType == "external";

    private SessionStatus EnrichStatus(SessionStatus st)
    {
        var hubSt = _deps.Hub.Registry.Get(st.SessionId);
        if (hubSt is not null)
        {
            // One that runs here says so itself; any other is as connected as its worker.
            st.Connected = st.Connected || (hubSt.WorkerWs is not null && !_hosted.ContainsKey(st.SessionId));
            st.IsHijacked = _deps.Hub.State.IsHijacked(hubSt);
            st.InputMode = hubSt.InputMode;
        }

        if (st.ConnectorType == "external")
        {
            st.Connected = hubSt?.WorkerWs is not null;
            st.LifecycleState = st.Connected ? SessionLifecycleState.Running : SessionLifecycleState.Stopped;
            st.InputMode = "hijack";
        }

        if (_deps.Registry.TryGetDefinition(st.SessionId, out var def) && def.ConnectorConfig.Count > 0)
        {
            st.ConnectorConfig = new Dictionary<string, object?>(def.ConnectorConfig);
        }

        return st;
    }
}
