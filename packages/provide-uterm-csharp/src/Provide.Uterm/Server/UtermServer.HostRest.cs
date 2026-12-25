//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Remaining host REST parity with Go: profiles, API keys, approvals, metrics,
/// security-posture, events stream/watch, session patch/bulk delete, quick connect.
/// </summary>
public sealed partial class UtermServer
{
    private void MapHostRestRoutes(WebApplication app)
    {
        // Profiles
        app.MapGet("/api/profiles", (Delegate)HandleListProfiles);
        app.MapPost("/api/profiles", (Delegate)HandleCreateProfile);
        app.MapGet("/api/profiles/{profileId}", (Delegate)HandleGetProfile);
        app.MapPut("/api/profiles/{profileId}", (Delegate)HandleUpdateProfile);
        app.MapDelete("/api/profiles/{profileId}", (Delegate)HandleDeleteProfile);
        app.MapPost("/api/profiles/{profileId}/connect", (Delegate)HandleConnectProfile);

        // API keys
        app.MapPost("/api/keys", (Delegate)HandleCreateApiKey);
        app.MapGet("/api/keys", (Delegate)HandleListApiKeys);
        app.MapDelete("/api/keys/{keyId}", (Delegate)HandleRevokeApiKey);

        // Approvals
        app.MapGet("/api/approvals", (Delegate)HandleListApprovals);
        app.MapPost("/api/approvals/{requestId}/approve", (Delegate)HandleApprove);
        app.MapPost("/api/approvals/{requestId}/reject", (Delegate)HandleReject);

        // Metrics + posture
        app.MapGet("/api/security-posture", (Delegate)HandleSecurityPosture);

        // Session extras
        app.MapPatch("/api/sessions/{sessionId}", (Delegate)HandlePatchSession);
        app.MapDelete("/api/sessions", (Delegate)HandleBulkDeleteSessions);
        app.MapGet("/api/sessions/{sessionId}/events/stream", (Delegate)HandleEventStream);
        app.MapGet("/api/sessions/{sessionId}/events/watch", (Delegate)HandleWatchSessionEvents);
        app.MapPost("/api/connect", (Delegate)HandleQuickConnect);
    }

    private IProfileStore EnsureProfiles() =>
        _deps.Profiles ?? (_lazyProfiles ??= new InMemoryProfileStore());

    private IProfileStore? _lazyProfiles;



    private ApiKeyStore EnsureApiKeys() =>
        _deps.ApiKeys ?? (_lazyApiKeys ??= new ApiKeyStore());

    private ApiKeyStore? _lazyApiKeys;

    private static bool CanReadProfile(AuthorizationService authz, Principal p, ConnectionProfile profile) =>
        authz.IsAdmin(p) || profile.Owner == p.SubjectId;

    private static bool CanMutateProfile(AuthorizationService authz, Principal p, ConnectionProfile profile) =>
        authz.IsAdmin(p) || profile.Owner == p.SubjectId;

    // ---- profiles ----------------------------------------------------------

    private async Task<IResult> HandleListProfiles(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var store = EnsureProfiles();
        var list = _deps.Authz.IsAdmin(p)
            ? store.ListProfiles(null)
            : store.ListProfiles(p.SubjectId);
        return Results.Json(list.Select(ProfileDto), JsonOpts);
    }

    private async Task<IResult> HandleCreateProfile(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.CanCreateSession(p))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        int? port = null;
        if (body.TryGetValue("port", out var portEl) && !IsFalsy(portEl))
        {
            (port, var badPort) = WholeNumber(body, "port");
            if (badPort is not null) return badPort;
        }

        var inputMode = Str(body, "input_mode", "open");
        var visibility = Str(body, "visibility", "private");
        if ((ChoiceRefusal(inputMode, "open", "hijack") ?? ChoiceRefusal(visibility, "private", "shared")) is { } badChoice)
        {
            return badChoice;
        }

        var now = _clock.Wall();
        var profile = new ConnectionProfile
        {
            ProfileId = "profile-" + Guid.NewGuid().ToString("N")[..12],
            Owner = p.SubjectId,
            Name = string.IsNullOrWhiteSpace(Str(body, "name")) ? "Unnamed" : Str(body, "name").Trim(),
            ConnectorType = string.IsNullOrWhiteSpace(Str(body, "connector_type"))
                ? "ssh"
                : Str(body, "connector_type"),
            Host = NullIfEmpty(Str(body, "host")),
            Port = port,
            Username = NullIfEmpty(Str(body, "username")),
            InputMode = inputMode,
            RecordingEnabled = body.TryGetValue("recording_enabled", out var re) && re.ValueKind == JsonValueKind.True,
            Visibility = visibility,
            CreatedAt = now,
            UpdatedAt = now,
        };
        if (body.TryGetValue("tags", out var tags) && tags.ValueKind == JsonValueKind.Array)
        {
            profile.Tags = StringList(tags);
        }

        var created = EnsureProfiles().CreateProfile(profile);
        Provide.Telemetry.Metrics.Counter("profiles_created_total").Add(1);
        return Results.Json(ProfileDto(created), JsonOpts);
    }

    private async Task<IResult> HandleGetProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var profile = EnsureProfiles().GetProfile(profileId);
        if (profile is null) return DetailError(404, "unknown profile: " + profileId);
        if (!CanReadProfile(_deps.Authz, p, profile)) return DetailError(403, "insufficient privileges");
        return Results.Json(ProfileDto(profile), JsonOpts);
    }

    private async Task<IResult> HandleUpdateProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var existing = EnsureProfiles().GetProfile(profileId);
        if (existing is null) return DetailError(404, "unknown profile: " + profileId);
        if (!CanMutateProfile(_deps.Authz, p, existing)) return DetailError(403, "insufficient privileges");
        var body = await ReadJson(ctx).ConfigureAwait(false);
        var (port, badPort) = WholeNumber(body, "port");
        if (body.TryGetValue("port", out var given) && given.ValueKind == JsonValueKind.Number && given.GetDouble() % 1 != 0)
        {
            // A new profile's port loses its fraction; the reference's model takes none.
            badPort = DetailError(422, "port must be a whole number");
        }

        if ((badPort
            ?? ChoiceRefusal(Str(body, "input_mode", existing.InputMode), "open", "hijack")
            ?? ChoiceRefusal(Str(body, "visibility", existing.Visibility), "private", "shared")) is { } refusal)
        {
            return refusal;
        }

        var updated = EnsureProfiles().UpdateProfile(profileId, prof =>
        {
            if (body.ContainsKey("name")) prof.Name = Str(body, "name", prof.Name);
            if (body.ContainsKey("host")) prof.Host = NullIfEmpty(Str(body, "host"));
            if (body.ContainsKey("username")) prof.Username = NullIfEmpty(Str(body, "username"));
            if (body.ContainsKey("connector_type")) prof.ConnectorType = Str(body, "connector_type", prof.ConnectorType);
            if (body.ContainsKey("visibility")) prof.Visibility = Str(body, "visibility", prof.Visibility);
            if (body.ContainsKey("input_mode")) prof.InputMode = Str(body, "input_mode", prof.InputMode);
            if (body.ContainsKey("port")) prof.Port = port;
            if (body.TryGetValue("tags", out var tags) && tags.ValueKind == JsonValueKind.Array)
            {
                prof.Tags = StringList(tags);
            }
        });
        return updated is null
            ? DetailError(404, "unknown profile: " + profileId)
            : Results.Json(ProfileDto(updated), JsonOpts);
    }

    private async Task<IResult> HandleDeleteProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var existing = EnsureProfiles().GetProfile(profileId);
        if (existing is null) return DetailError(404, "unknown profile: " + profileId);
        if (!CanMutateProfile(_deps.Authz, p, existing)) return DetailError(403, "insufficient privileges");
        EnsureProfiles().DeleteProfile(profileId);
        return Results.Json(new { ok = true }, JsonOpts);
    }

    private async Task<IResult> HandleConnectProfile(HttpContext ctx, string profileId)
    {
        if (!SafeId.IsMatch(profileId)) return DetailError(422, "invalid profile_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var profile = EnsureProfiles().GetProfile(profileId);
        if (profile is null) return DetailError(404, "unknown profile: " + profileId);
        if (!CanReadProfile(_deps.Authz, p, profile) || !_deps.Authz.CanCreateSession(p))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        // Wire parity with Go handleConnectProfile: fold profile fields into connector_config.
        var connectorConfig = new Dictionary<string, object?>(StringComparer.Ordinal);
        if (!string.IsNullOrWhiteSpace(profile.Host)) connectorConfig["host"] = profile.Host;
        if (profile.Port is > 0) connectorConfig["port"] = profile.Port.Value;
        if (!string.IsNullOrWhiteSpace(profile.Username)) connectorConfig["username"] = profile.Username;
        var password = Str(body, "password");
        if (!string.IsNullOrEmpty(password))
        {
            connectorConfig["password"] = password; // pragma: allowlist secret
        }

        var answer = await ConnectNewSessionAsync(ctx, p, new SessionDefinition
        {
            DisplayName = profile.Name,
            ConnectorType = profile.ConnectorType,
            InputMode = profile.InputMode,
            Tags = profile.Tags.ToList(),
            RecordingEnabled = profile.RecordingEnabled ? true : null,
            ConnectorConfig = connectorConfig,
        }).ConfigureAwait(false);
        Provide.Telemetry.Metrics.Counter("profile_connect_total").Add(1);
        return answer;
    }

    /// <summary>
    /// Creates and starts a session of <paramref name="p"/>'s own and answers with
    /// its status and the address of its page, as quick connect and a profile's
    /// connect both do.
    /// </summary>
    private async Task<IResult> ConnectNewSessionAsync(HttpContext ctx, Principal p, SessionDefinition def)
    {
        def.SessionId = "connect-" + Guid.NewGuid().ToString("N")[..12];
        def.Owner = p.SubjectId;
        def.Visibility = "private";
        def.Ephemeral = true;
        if (InsertNewSession(def) is { } full)
        {
            return DetailError(409, full);
        }

        var st = await ActivateSessionAsync(def.SessionId, def, ctx.RequestAborted).ConfigureAwait(false);
        var answer = JsonSerializer.SerializeToNode(EnrichStatus(st!), JsonOpts)!;
        answer["url"] = UiPaths.MountPrefix(_deps.Config.Ui.AppPath, "/app") + "/session/" + def.SessionId;
        answer["connector_config"] = JsonSerializer.SerializeToNode(ConnectorSecrets.Masked(def.ConnectorConfig), JsonOpts);
        return Results.Json(answer, JsonOpts);
    }

    private static object ProfileDto(ConnectionProfile p) => new
    {
        profile_id = p.ProfileId,
        owner = p.Owner,
        name = p.Name,
        connector_type = p.ConnectorType,
        host = p.Host,
        port = p.Port,
        username = p.Username,
        tags = p.Tags,
        input_mode = p.InputMode,
        recording_enabled = p.RecordingEnabled,
        visibility = p.Visibility,
        created_at = p.CreatedAt,
        updated_at = p.UpdatedAt,
    };

    // ---- API keys ----------------------------------------------------------

    private async Task<IResult> HandleCreateApiKey(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "admin role required");
        if (!_deps.Config.Auth.ApiKeysEnabled)
        {
            return DetailError(403, "API key management is disabled");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        var name = Str(body, "name").Trim();
        if (string.IsNullOrEmpty(name)) return DetailError(422, "name is required");
        if (!body.TryGetValue("scopes", out var scopesEl) || scopesEl.ValueKind != JsonValueKind.Array)
        {
            return DetailError(422, "scopes is required");
        }

        var scopes = new StringSet();
        var invalid = new List<string>();
        foreach (var item in scopesEl.EnumerateArray())
        {
            var sc = item.ValueKind == JsonValueKind.String ? (item.GetString() ?? "").Trim() : "";
            if (sc.Length == 0) continue;
            if (sc is not ("viewer" or "operator" or "admin"))
            {
                invalid.Add(sc);
                continue;
            }

            scopes.Add(sc);
        }

        if (scopes.Count == 0 && invalid.Count == 0)
        {
            return DetailError(422, "scopes must include at least one role scope");
        }

        if (invalid.Count > 0)
        {
            return DetailError(422, "invalid role scopes: " + string.Join(", ", invalid.OrderBy(s => s))
                + " (allowed: admin, operator, viewer)");
        }

        if (body.ContainsKey("tenant_id"))
        {
            return DetailError(422, "tenant_id is server-assigned and cannot be supplied");
        }

        var (expires, badExpiry) = WholeNumber(body, "expires_in_s");
        if (badExpiry is not null) return badExpiry;
        if (expires < 60) return DetailError(422, "expires_in_s must be >= 60");

        var tenant = p.TenantId ?? "";
        var (raw, rec) = EnsureApiKeys().Create(name, scopes, expires, tenant);
        return Results.Json(new
        {
            key = raw,
            key_id = rec.KeyId,
            name = rec.Name,
            tenant_id = rec.TenantId,
            scopes = rec.Scopes.ToList(),
            created_at = rec.CreatedAt,
            expires_at = rec.ExpiresAt,
        }, JsonOpts);
    }

    private async Task<IResult> HandleListApiKeys(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "admin role required");
        if (!_deps.Config.Auth.ApiKeysEnabled) return DetailError(403, "API key management is disabled");
        var keys = string.IsNullOrEmpty(p.TenantId)
            ? EnsureApiKeys().ListKeys()
            : EnsureApiKeys().ListKeysForTenant(p.TenantId!);
        return Results.Json(keys.Select(k => new
        {
            key_id = k.KeyId,
            name = k.Name,
            tenant_id = k.TenantId,
            scopes = k.Scopes.ToList(),
            created_at = k.CreatedAt,
            expires_at = k.ExpiresAt,
            revoked = k.Revoked,
        }), JsonOpts);
    }

    private async Task<IResult> HandleRevokeApiKey(HttpContext ctx, string keyId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "admin role required");
        if (!_deps.Config.Auth.ApiKeysEnabled) return DetailError(403, "API key management is disabled");
        if (!SafeId.IsMatch(keyId)) return DetailError(422, "invalid key_id");
        var ok = string.IsNullOrEmpty(p.TenantId)
            ? EnsureApiKeys().Revoke(keyId)
            : EnsureApiKeys().RevokeForTenant(keyId, p.TenantId!);
        if (!ok) return DetailError(404, "unknown key: " + keyId);
        return Results.Json(new { ok = true, key_id = keyId }, JsonOpts);
    }

    // ---- Approvals ---------------------------------------------------------

    private async Task<IResult> HandleListApprovals(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "Admin role required");
        var pending = _deps.Hub.Approvals.PendingApprovals();
        return Results.Json(pending.Select(r => new
        {
            id = r.Id,
            worker_id = r.WorkerId,
            submitter_id = r.SubmitterId,
            command = r.Command,
            status = r.Status.ToString().ToLowerInvariant(),
            created_at = r.CreatedAt,
            expires_at = r.ExpiresAt,
        }), JsonOpts);
    }

    /// <summary>
    /// Approve a held command: claim it once, then inject it — and the
    /// submitter's buffered keystrokes — to the worker at the exact ownership
    /// generation it was held at.
    /// </summary>
    /// <remarks>
    /// 409 is the case a claim alone cannot express: the request was pending and
    /// the admin did decide, but the submitter's lease moved between the hold and
    /// the injection, so nothing ran. Answering 200 there would tell an operator
    /// a command executed when it never reached the worker. Port of Go
    /// <c>handleApprove</c>.
    /// </remarks>
    private async Task<IResult> HandleApprove(HttpContext ctx, string requestId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "Admin role required");
        var req = _deps.Hub.Approvals.Get(requestId);
        if (req is null) return DetailError(404, "Approval request not found");
        if (req.SubmitterId == p.SubjectId) return DetailError(403, "Cannot approve your own command");
        var outcome = await _deps.Hub
            .ResolveApprovalAsync(requestId, approve: true, reason: null, p.SubjectId, ctx.RequestAborted)
            .ConfigureAwait(false);
        return !outcome.Claimed
            ? DetailError(400, "Approval request is not pending")
            : !outcome.Delivered
                ? DetailError(409, "Approval delivery refused: " + outcome.Detail)
                : Results.Json(
                    outcome.Detail is { } detail ? new { status = "approved", detail } : (object)new { status = "approved" }, JsonOpts);
    }

    /// <summary>
    /// Reject a held command: claim it once, broadcast the red banner, and drop
    /// the submitter's buffered keystrokes unreplayed. Port of Go
    /// <c>handleReject</c>.
    /// </summary>
    private async Task<IResult> HandleReject(HttpContext ctx, string requestId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "Admin role required");
        var req = _deps.Hub.Approvals.Get(requestId);
        if (req is null) return DetailError(404, "Approval request not found");
        if (req.SubmitterId == p.SubjectId) return DetailError(403, "Cannot reject your own command");
        var reason = ctx.Request.Query["reason"].ToString();
        var outcome = await _deps.Hub
            .ResolveApprovalAsync(
                requestId,
                approve: false,
                string.IsNullOrEmpty(reason) ? null : reason,
                p.SubjectId,
                ctx.RequestAborted)
            .ConfigureAwait(false);
        if (!outcome.Claimed)
        {
            return DetailError(400, "Approval request is not pending");
        }

        return Results.Json(new { status = "rejected" }, JsonOpts);
    }



    private async Task<IResult> HandleSecurityPosture(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var secure = _deps.Config.Security.Mode == "strict";
        var headers = SecurityHeaders.ResolveSecurityHeaders(_deps.Config.Security)
            .Select(h => new[] { h.Header, h.Value })
            .ToList();
        var posture = new Dictionary<string, object?>
        {
            ["environment"] = _deps.Config.Environment ?? "development",
            ["secure"] = secure,
            ["headers"] = headers,
        };
        if (_deps.Authz.IsAdmin(p) || _deps.Authz.HasRole(p, "operator"))
        {
            posture["mode"] = _deps.Config.Security.Mode;
            posture["auth_mode"] = _deps.Config.Auth.Mode;
            posture["metrics_require_auth"] = _deps.Config.Security.MetricsRequireAuth;
            posture["block_private_connector_targets"] = _deps.Config.Security.BlockPrivateConnectorTargets;
        }

        return Results.Json(posture, JsonOpts);
    }

    // ---- Session patch / bulk / connect / events ---------------------------

    private async Task<IResult> HandlePatchSession(HttpContext ctx, string sessionId)
    {
        if (!SafeId.IsMatch(sessionId)) return DetailError(422, "invalid session_id");
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Registry.TryGetDefinition(sessionId, out var def))
        {
            return DetailError(404, "unknown session: " + sessionId);
        }

        if (!_deps.Authz.CanMutateSession(p, def, "session.control.update"))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        if (SessionFieldRefusal(body) is { } badField) return badField;
        string? display = body.ContainsKey("display_name") ? Str(body, "display_name") : null;
        string? vis = body.ContainsKey("visibility") ? Str(body, "visibility") : null;
        var tags = body.TryGetValue("tags", out var tagsEl) ? StringList(tagsEl) : null;

        var st = _deps.Registry.PatchSession(sessionId, display, vis, tags);
        return st is null
            ? DetailError(404, "unknown session: " + sessionId)
            : Results.Json(EnrichStatus(st), JsonOpts);
    }

    private async Task<IResult> HandleBulkDeleteSessions(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.IsAdmin(p)) return DetailError(403, "insufficient privileges");
        if (await ReadJsonObject(ctx).ConfigureAwait(false) is not { } body) return NotAnObject();
        var filter = new Dictionary<string, JsonElement>();
        if (body.TryGetValue("filter", out var filterEl))
        {
            if (filterEl.ValueKind != JsonValueKind.Object) return DetailError(422, "filter must be an object");
            filter = Fields(filterEl);
        }

        var state = NullIfEmpty(Str(filter, "state").Trim());
        var (olderThanS, badAge) = FiniteNumber(filter, "older_than_s");
        if (badAge is not null) return badAge;
        var now = _clock.Wall();
        // One by one through DeleteSessionAsync, so each deleted session's
        // recording is retired before its id is free again.
        var ids = _deps.Registry.ListWithDefinitions()
            .Where(item => item.Status is not null
                && (state is null || item.Status.LifecycleState == state)
                && (olderThanS is null || now - item.Status.StoppedAt >= olderThanS))
            .Select(item => item.Status!.SessionId)
            .ToList();
        var n = 0;
        foreach (var id in ids)
        {
            if (await DeleteSessionAsync(id).ConfigureAwait(false)) n++;
        }

        return Results.Json(new { ok = true, deleted = n }, JsonOpts);
    }

    private async Task HandleEventStream(HttpContext ctx, string sessionId)
    {
        var (p, err) = await TryReadableSession(ctx, sessionId).ConfigureAwait(false);
        if (err is not null)
        {
            await err.ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        string? pattern = NullIfEmpty(ctx.Request.Query["pattern"].ToString());
        if (PatternRefusal(pattern) is { } badPattern)
        {
            await badPattern.ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        ctx.Response.Headers.ContentType = "text/event-stream";
        ctx.Response.Headers.CacheControl = "no-cache";
        ctx.Response.Headers["X-Accel-Buffering"] = "no";
        await ctx.Response.StartAsync().ConfigureAwait(false);

        // A share viewer's stream is registered so a revoke can end it, then
        // checked once registered: a revoke between the read check and here
        // would otherwise miss it.
        using var viewerStream = _viewerStreams.Register(sessionId, p!);
        SseOpenHook(sessionId);
        if (_deps.Authz.ShareViewerRevoked(p!, sessionId))
        {
            await WriteViewerRevokedAsync(ctx).ConfigureAwait(false);
            return;
        }

        IReadOnlyCollection<string>? eventTypes = null;
        var et = ctx.Request.Query["event_types"].ToString();
        if (!string.IsNullOrWhiteSpace(et))
        {
            eventTypes = et.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        }

        var view = _deps.Hub.EventViewFor(ReadsOutput(sessionId, p!), pattern);
        var (sub, unsub) = _deps.Hub.EventBus.Watch(sessionId, eventTypes, view is null ? pattern : null);
        try
        {
            // Snapshot recent ring buffer first (matches Python stream bootstrap).
            foreach (var evt in _deps.Hub.Router.GetRecentEvents(sessionId, 50))
            {
                var shown = view is null ? evt : await view.ShowAsync(evt, ctx.RequestAborted).ConfigureAwait(false);
                if (shown is null) continue; // not what the pattern asks for
                var json = JsonSerializer.Serialize(shown, JsonOpts);
                await ctx.Response.WriteAsync("data: " + json + "\n\n", ctx.RequestAborted).ConfigureAwait(false);
                await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);
            }

            // Immediate heartbeat so clients/tests see a first chunk without waiting 15s.
            await ctx.Response.WriteAsync("data: {\"type\":\"heartbeat\"}\n\n", ctx.RequestAborted)
                .ConfigureAwait(false);
            await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);

            // UTERM_TEST_MODE shortens heartbeats so live tests can hit the timer arm.
            var beat = string.Equals(
                Environment.GetEnvironmentVariable("UTERM_TEST_MODE"), "1", StringComparison.Ordinal)
                ? TimeSpan.FromMilliseconds(80)
                : TimeSpan.FromSeconds(15);
            // Ends only by returning (worker gone) or by the request aborting,
            // which surfaces as the OperationCanceledException caught below.
            while (true)
            {
                using var beatCts = CancellationTokenSource.CreateLinkedTokenSource(
                    ctx.RequestAborted, viewerStream.Token);
                beatCts.CancelAfter(beat);
                try
                {
                    // Only this handler's own finally completes the channel, so
                    // the wait never reports "completed" while the loop runs.
                    _ = await sub.Channel.Reader.WaitToReadAsync(beatCts.Token).ConfigureAwait(false);
                    while (sub.Channel.Reader.TryRead(out var item))
                    {
                        if (item is null)
                        {
                            await ctx.Response.WriteAsync(
                                "data: {\"type\":\"worker_disconnected\"}\n\n",
                                ctx.RequestAborted).ConfigureAwait(false);
                            await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);
                            return;
                        }

                        var shown = view is null ? item : await view.ShowAsync(item, ctx.RequestAborted).ConfigureAwait(false);
                        if (shown is null) continue;
                        var json = JsonSerializer.Serialize(shown, JsonOpts);
                        await ctx.Response.WriteAsync("data: " + json + "\n\n", ctx.RequestAborted)
                            .ConfigureAwait(false);
                        await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);
                    }
                }
                catch (OperationCanceledException) when (!ctx.RequestAborted.IsCancellationRequested)
                {
                    if (viewerStream.Token.IsCancellationRequested)
                    {
                        await WriteViewerRevokedAsync(ctx).ConfigureAwait(false);
                        return;
                    }

                    await ctx.Response.WriteAsync("data: {\"type\":\"heartbeat\"}\n\n", ctx.RequestAborted)
                        .ConfigureAwait(false);
                    await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);
                }
            }
        }
        catch (OperationCanceledException)
        {
            // client gone
        }
        finally
        {
            unsub();
        }
    }

    private static async Task WriteViewerRevokedAsync(HttpContext ctx)
    {
        await ctx.Response.WriteAsync("data: " + ShareViewerStreams.RevokedEvent + "\n\n", ctx.RequestAborted)
            .ConfigureAwait(false);
        await ctx.Response.Body.FlushAsync(ctx.RequestAborted).ConfigureAwait(false);
    }

    private async Task<IResult> HandleWatchSessionEvents(HttpContext ctx, string sessionId)
    {
        var (p, err) = await TryReadableSession(ctx, sessionId).ConfigureAwait(false);
        if (err is not null) return err;
        var timeoutMs = 5000;
        if (int.TryParse(ctx.Request.Query["timeout_ms"], out var tms))
        {
            timeoutMs = Math.Clamp(tms, 100, 30000);
        }

        var maxEvents = 50;
        if (int.TryParse(ctx.Request.Query["max_events"], out var me))
        {
            maxEvents = Math.Clamp(me, 1, 200);
        }

        IReadOnlyCollection<string>? eventTypes = null;
        var et = ctx.Request.Query["event_types"].ToString();
        if (!string.IsNullOrWhiteSpace(et))
        {
            eventTypes = et.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        }

        string? pattern = NullIfEmpty(ctx.Request.Query["pattern"].ToString());
        if (PatternRefusal(pattern) is { } badPattern) return badPattern;

        // Real long-poll on EventBus (Python watch_session_events / Go shape).
        var result = await _deps.Hub.EventBus.WatchAsync(
            sessionId,
            TimeSpan.FromMilliseconds(timeoutMs),
            maxEvents,
            eventTypes,
            pattern,
            _deps.Hub.EventViewFor(ReadsOutput(sessionId, p!), pattern),
            ctx.RequestAborted).ConfigureAwait(false);

        // The cutoff was checked when the poll started; a revoke during the wait
        // must not still get one batch of events out.
        if (_deps.Authz.ShareViewerRevoked(p!, sessionId))
        {
            return DetailError(403, "insufficient privileges");
        }

        return Results.Json(new
        {
            session_id = sessionId,
            events = result.Events,
            dropped_count = result.DroppedCount,
            timed_out = result.TimedOut,
        }, JsonOpts);
    }

    private async Task<IResult> HandleQuickConnect(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.CanCreateSession(p))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJson(ctx).ConfigureAwait(false);
        var connectorType = string.IsNullOrWhiteSpace(Str(body, "connector_type"))
            ? "ssh"
            : Str(body, "connector_type").Trim();
        var displayName = string.IsNullOrWhiteSpace(Str(body, "display_name"))
            ? connectorType
            : Str(body, "display_name");
        var inputMode = Str(body, "input_mode", "open").Trim();
        if (ChoiceRefusal(inputMode, "open", "hijack") is { } refusal) return refusal;
        var answer = await ConnectNewSessionAsync(ctx, p, new SessionDefinition
        {
            DisplayName = displayName,
            ConnectorType = connectorType,
            InputMode = inputMode,
            Tags = body.TryGetValue("tags", out var tags) && tags.ValueKind == JsonValueKind.Array ? StringList(tags) : [],
            RecordingEnabled = body.TryGetValue("recording_enabled", out var recorded) && !IsFalsy(recorded) ? true : null,
            ConnectorConfig = ConnectorConfigFrom(body),
        }).ConfigureAwait(false);
        Provide.Telemetry.Metrics.Counter("quick_connect_total").Add(1);
        return answer;
    }

    private static string? NullIfEmpty(string s) => string.IsNullOrWhiteSpace(s) ? null : s.Trim();
}
