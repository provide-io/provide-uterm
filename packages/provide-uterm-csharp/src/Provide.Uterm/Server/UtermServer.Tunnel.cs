//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Server;

/// <summary>
/// Binary tunnel WS + inspect page + tunnel host REST lifecycle
/// (Python routes/tunnels.py + Go routes_tunnels_full.go).
/// </summary>
public sealed partial class UtermServer
{
    private void MapTunnelRoutes(WebApplication app)
    {
        app.Map("/tunnel/{workerId}", HandleTunnelWs).AllowAnonymous().WithMetadata(new OpenDoor(Door.Agent));
        // Host lifecycle REST (create/list/rotate/revoke + share consumer).
        app.MapPost("/api/tunnels", (Delegate)HandleCreateTunnel);
        app.MapGet("/api/tunnels", (Delegate)HandleListTunnels);
        app.MapDelete("/api/tunnels/{tunnelId}/tokens", (Delegate)HandleRevokeTunnelTokens);
        app.MapPost("/api/tunnels/{tunnelId}/tokens/rotate", (Delegate)HandleRotateTunnelTokens);
        app.MapGet("/s/{sessionId}", (Delegate)HandleShareConsumer).AllowAnonymous();
    }

    internal MemoryTunnelStore EnsureTunnelStore() =>
        _deps.TunnelStore ?? (_lazyTunnelStore ??= new MemoryTunnelStore());

    private MemoryTunnelStore? _lazyTunnelStore;

    private string TunnelBaseUrl(HttpContext ctx)
    {
        var pub = _deps.Config.Server.PublicBaseUrl;
        if (!string.IsNullOrWhiteSpace(pub))
        {
            return pub.TrimEnd('/');
        }

        var scheme = ctx.Request.Scheme;
        var host = ctx.Request.Host.Value ?? "127.0.0.1";
        return $"{scheme}://{host}";
    }

    private static string WsBaseUrl(string httpBase) =>
        httpBase.Replace("https://", "wss://", StringComparison.OrdinalIgnoreCase)
            .Replace("http://", "ws://", StringComparison.OrdinalIgnoreCase);

    private static string TunnelSharePage(string tunnelType) =>
        tunnelType == "http" ? "inspect" : "session";

    private async Task<IResult> HandleCreateTunnel(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!_deps.Authz.CanCreateSession(p))
        {
            return DetailError(403, "insufficient privileges");
        }

        var (body, unreadable) = await ReadBody(ctx).ConfigureAwait(false);
        if (unreadable is not null) return unreadable;
        if (TenantRefusal(body) is { } namesTenant) return namesTenant;
        var (requestedTtl, badTtl) = WholeNumber(body, "ttl_s");
        if (badTtl is not null) return badTtl;
        var tunnelType = Str(body, "tunnel_type", "terminal");
        var displayName = Str(body, "display_name", "tunnel").Trim();
        if (string.IsNullOrEmpty(displayName)) displayName = "tunnel";
        var tunnelId = "tunnel-" + Guid.NewGuid().ToString("N")[..12];

        var workerToken = TunnelTokens.GenerateToken();
        var shareToken = TunnelTokens.GenerateToken();
        var controlToken = TunnelTokens.GenerateToken();

        var tunnelCfg = _deps.Config.Tunnel;
        var ttlS = Math.Clamp(requestedTtl ?? tunnelCfg.TokenTtlS, 60, Math.Max(60, tunnelCfg.TokenTtlS * 24));
        var now = _clock.Wall();
        var expiresAt = now + ttlS;
        string? issuedIp = null;
        if (tunnelCfg.IpBinding)
        {
            issuedIp = ctx.Connection.RemoteIpAddress?.ToString();
        }

        var full = InsertNewSession(new SessionDefinition
        {
            SessionId = tunnelId,
            DisplayName = displayName,
            ConnectorType = "websocket",
            ConnectorConfig = new() { ["tunnel_type"] = tunnelType },
            AutoStart = false,
            Ephemeral = true,
            RecordingEnabled = true,
            Visibility = "private",
            Owner = p.SubjectId,
            TenantId = p.TenantId,
        });
        if (full is not null)
        {
            return DetailError(409, full);
        }

        var store = EnsureTunnelStore();
        store.PutToken(tunnelId, new TokenRecord
        {
            WorkerTokenHash = TunnelTokens.HashToken(workerToken),
            ShareTokenHash = TunnelTokens.HashToken(shareToken),
            ControlTokenHash = TunnelTokens.HashToken(controlToken),
            CreatedAt = now,
            ExpiresAt = expiresAt,
            IssuedIp = issuedIp,
            TunnelType = tunnelType,
            SharePage = TunnelSharePage(tunnelType),
        });
        var (shareInvite, controlInvite) = store.IssueInvites(
            tunnelId, shareToken, controlToken, expiresAt, now, issuedIp);
        Audit(ctx, "tunnel.create", p, tunnelId, p.TenantId, new() { ["tunnel_type"] = tunnelType, ["ttl_s"] = ttlS });

        var baseUrl = TunnelBaseUrl(ctx);
        return Results.Json(new
        {
            tunnel_id = tunnelId,
            display_name = displayName,
            tunnel_type = tunnelType,
            ws_endpoint = WsBaseUrl(baseUrl) + "/tunnel/" + tunnelId,
            worker_token = workerToken,
            share_url = baseUrl + "/s/" + tunnelId + "?invite=" + shareInvite,
            control_url = baseUrl + "/s/" + tunnelId + "?invite=" + controlInvite,
            expires_at = expiresAt,
        }, JsonOpts);
    }

    /// <summary>
    /// Whether <paramref name="p"/> is the session's owner or an admin of its tenant, who take
    /// back its links and anybody's lease on it.
    /// </summary>
    private bool ManagesSession(Principal p, SessionDefinition def) =>
        _deps.Authz.Belongs(p, def) && (_deps.Authz.IsAdmin(p) || _deps.Authz.IsOwner(p, def));

    private async Task<IResult> HandleListTunnels(HttpContext ctx)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var everything = _deps.Authz.IsSystemAdmin(p);
        var store = EnsureTunnelStore();
        var outList = new List<object>();
        foreach (var (id, rec) in store.ListTokens())
        {
            if (!everything && !(_deps.Registry.TryGetDefinition(id, out var def) && ManagesSession(p, def))) continue;

            outList.Add(new
            {
                tunnel_id = id,
                tunnel_type = rec.TunnelType,
                share_page = rec.SharePage,
                created_at = rec.CreatedAt,
                expires_at = rec.ExpiresAt,
            });
        }

        return Results.Json(outList, JsonOpts);
    }

    private async Task<IResult> HandleRevokeTunnelTokens(HttpContext ctx, string tunnelId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        var there = _deps.Registry.TryGetDefinition(tunnelId, out var def);
        // One of another tenant is answered as one that is gone, and keeps its tokens.
        if (!there || _deps.Authz.CanKnowOf(p, def))
        {
            if (there && !ManagesSession(p, def)) return DetailError(403, "insufficient privileges");
            DropTunnelTokens(tunnelId);
            _visits.SessionChanged(tunnelId);
            Audit(ctx, "tunnel.tokens.revoke", p, tunnelId, def?.TenantId);
        }

        return Results.Json(new { ok = true, session_id = tunnelId }, JsonOpts);
    }

    private async Task<IResult> HandleRotateTunnelTokens(HttpContext ctx, string tunnelId)
    {
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!TryKnownSession(p, tunnelId, out var def)) return UnknownSession(tunnelId);
        if (!ManagesSession(p, def)) return DetailError(403, "insufficient privileges");

        var store = EnsureTunnelStore();
        var old = store.GetToken(tunnelId);
        if (old is null)
        {
            return DetailError(404, "no tunnel tokens for " + tunnelId);
        }

        var tunnelCfg = _deps.Config.Tunnel;
        var ttlS = tunnelCfg.TokenTtlS;
        var now = _clock.Wall();
        var expiresAt = now + ttlS;
        var workerToken = TunnelTokens.GenerateToken();
        var shareToken = TunnelTokens.GenerateToken();
        var controlToken = TunnelTokens.GenerateToken();
        string? issuedIp = null;
        if (tunnelCfg.IpBinding)
        {
            issuedIp = ctx.Connection.RemoteIpAddress?.ToString();
        }

        var tunnelType = string.IsNullOrEmpty(old.TunnelType) ? "terminal" : old.TunnelType;
        store.PutToken(tunnelId, new TokenRecord
        {
            WorkerTokenHash = TunnelTokens.HashToken(workerToken),
            ShareTokenHash = TunnelTokens.HashToken(shareToken),
            ControlTokenHash = TunnelTokens.HashToken(controlToken),
            CreatedAt = now,
            ExpiresAt = expiresAt,
            IssuedIp = issuedIp,
            TunnelType = tunnelType,
            SharePage = TunnelSharePage(tunnelType),
        });
        store.DiscardInvitesForSession(tunnelId);
        var (shareInvite, controlInvite) = store.IssueInvites(
            tunnelId, shareToken, controlToken, expiresAt, now, issuedIp);
        _visits.SessionChanged(tunnelId);
        Audit(ctx, "tunnel.tokens.rotate", p, tunnelId, def.TenantId);
        var baseUrl = TunnelBaseUrl(ctx);
        return Results.Json(new
        {
            tunnel_id = tunnelId,
            ws_endpoint = WsBaseUrl(baseUrl) + "/tunnel/" + tunnelId,
            worker_token = workerToken,
            share_url = baseUrl + "/s/" + tunnelId + "?invite=" + shareInvite,
            control_url = baseUrl + "/s/" + tunnelId + "?invite=" + controlInvite,
            expires_at = expiresAt,
        }, JsonOpts);
    }

    private IResult HandleShareConsumer(HttpContext ctx, string sessionId)
    {
        if (!WorkerPathId(sessionId))
        {
            return DetailError(422, "invalid session_id");
        }

        var store = EnsureTunnelStore();
        var entry = store.GetToken(sessionId);
        var inviteValue = ctx.Request.Query["invite"].ToString();
        Invite? invite = null;
        if (!string.IsNullOrEmpty(inviteValue))
        {
            invite = store.ConsumeInviteValue(inviteValue, sessionId, _clock.Wall());
            if (invite is null)
            {
                return DetailError(403, "invalid or expired invite");
            }

            var tokenHash = invite.Role == TunnelRole.Operator ? entry?.ControlTokenHash : entry?.ShareTokenHash;
            if (!TunnelTokens.InviteMatchesTokenHash(invite, tokenHash ?? ""))
            {
                return DetailError(403, "stale invite");
            }
        }

        var page = entry?.SharePage;
        if (string.IsNullOrEmpty(page)) page = "session";
        if (invite is not null && invite.Role == TunnelRole.Operator)
        {
            page = "operator";
        }

        var appPath = UiPaths.MountPrefix(_deps.Config.Ui.AppPath, "/app");
        var target = appPath + "/" + page + "/" + sessionId;
        if (invite is not null)
        {
            var cookieOpts = new CookieOptions
            {
                Path = "/",
                HttpOnly = true,
                Secure = _deps.Config.Tunnel.CookieSecure,
                SameSite = _deps.Config.Tunnel.CookieSamesite.ToLowerInvariant() switch
                {
                    "strict" => SameSiteMode.Strict,
                    "none" => SameSiteMode.None,
                    _ => SameSiteMode.Lax,
                },
            };
            ctx.Response.Cookies.Append(TunnelCookie(sessionId), invite.TunnelToken, cookieOpts);
        }

        return Results.Redirect(target);
    }

    private async Task HandleTunnelWs(HttpContext ctx, string workerId)
    {
        if (!ctx.WebSockets.IsWebSocketRequest)
        {
            ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
            return;
        }

        if (!WorkerPathId(workerId))
        {
            ctx.Response.StatusCode = StatusCodes.Status422UnprocessableEntity;
            return;
        }

        if (!MayServeTunnel(ctx, workerId))
        {
            await RefuseHandshakeAsync(ctx, StatusCodes.Status401Unauthorized, "authentication required").ConfigureAwait(false);
            return;
        }

        var arrival = Hub.ConnectionManager.NextArrival();
        using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
        var conn = new TunnelAgentConn(ws);
        // Same as the worker WS route: a configured session's own mode, seeded
        // before registration creates the state with the unknown-worker
        // default, so attaching a tunnel does not silently arbitrate a session
        // configured as open. A tunnel that means `hijack` says so in its
        // `open` control frame, which HandleTunnelControl applies.
        var hadWorkerState = _deps.Hub.Registry.Contains(workerId);
        if (!await TakesWorkerAsync(workerId, conn, ws, arrival, ctx.RequestAborted).ConfigureAwait(false)) return;

        if (!hadWorkerState && _deps.Registry.TryGetDefinition(workerId, out var tdef))
        {
            _deps.Hub.Registry.Get(workerId)!.InputMode = tdef.InputMode;
        }

        MarkWorker(workerId, isOnline: true);

        await _deps.Hub.Conn.BroadcastToBrowsersAsync(
            workerId,
            new Dictionary<string, object?>
            {
                ["type"] = "worker_connected",
                ["worker_id"] = workerId,
                ["ts"] = _clock.Wall(),
            },
            CancellationToken.None).ConfigureAwait(false);

        var output = new TunnelText();
        try
        {
            while (ws.State == WebSocketState.Open)
            {
                WebSocketMessage message;
                try
                {
                    message = await WebSocketMessageReader.ReadAsync(
                        ws,
                        _deps.Hub.MaxWsMessageBytes,
                        ctx.RequestAborted,
                        _tunnelFragmentObserved)
                        .ConfigureAwait(false);
                }
                catch (WebSocketMessageException ex)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(ws, ex.CloseStatus, ex.Message)
                        .ConfigureAwait(false);
                    break;
                }

                if (message.IsClose)
                {
                    await WebSocketCloseHandler.CloseAndTerminateAsync(
                            ws,
                            message.CloseStatus ?? WebSocketCloseStatus.NormalClosure,
                            message.CloseStatusDescription)
                        .ConfigureAwait(false);
                    break;
                }
                // DecodeFrame refuses only payloads shorter than its 2-byte header.
                if (message.Payload.Length < 2) continue;

                var frame = TunnelCodec.DecodeFrame(message.Payload);
                if (!await ProcessTunnelFrameAsync(workerId, conn, frame, output, ctx.RequestAborted)
                        .ConfigureAwait(false))
                {
                    break;
                }
            }
        }
        finally
        {
            try
            {
                await ShowTunnelOutputAsync(workerId, conn, output.EndAll(), CancellationToken.None).ConfigureAwait(false);
            }
            finally
            {
                await _deps.Hub.Conn.ReconcileWorkerDisconnectAsync(workerId, conn)
                    .ConfigureAwait(false);
            }

            await CloseWorkerAsync(workerId, ws).ConfigureAwait(false);
        }
    }

    /// <summary>Apply one already-decoded frame from the tunnel worker transport.</summary>
    internal async Task<bool> ProcessTunnelFrameAsync(
        string workerId,
        IWorkerWs worker,
        TunnelFrame frame,
        TunnelText output,
        CancellationToken cancellationToken = default)
    {
        if (frame.IsControl)
        {
            return await HandleTunnelControlAsync(workerId, worker, frame.Payload, cancellationToken)
                .ConfigureAwait(false);
        }

        if (frame.IsEof)
        {
            return await ShowTunnelOutputAsync(workerId, worker, output.End(frame.Channel), cancellationToken, frame.Channel).ConfigureAwait(false);
        }

        if (frame.Channel == TunnelProtocol.ChannelHttp)
        {
            Dictionary<string, object?> httpMsg;
            try
            {
                httpMsg = HttpMessage(frame.Payload);
            }
            catch (Exception ex) when (ex is JsonException or FormatException or InvalidOperationException or ArgumentException or ProtocolException)
            {
                _deps.Hub.Log("warning", $"tunnel_bad_http_frame worker_id={workerId} error={ex.Message}");
                return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
            }

            if (!_deps.Hub.Conn.TryAppendWorkerEvent(
                    workerId,
                    worker,
                    (string)httpMsg.GetValueOrDefault("type", "http")!,
                    httpMsg))
            {
                return false;
            }
            await _deps.Hub.Conn.BroadcastToBrowsersAsync(workerId, httpMsg, cancellationToken)
                .ConfigureAwait(false);
            return true;
        }

        return await ShowTunnelOutputAsync(workerId, worker, output.More(frame.Channel, frame.Payload), cancellationToken, frame.Channel)
            .ConfigureAwait(false);
    }

    /// <summary>Show what a tunnel's program printed; false if a newer connection stands in the agent's place.</summary>
    private async Task<bool> ShowTunnelOutputAsync(string workerId, IWorkerWs worker, string text, CancellationToken cancellationToken, int channel = -1)
    {
        if (text.Length == 0) return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
        var share = channel == TunnelProtocol.ChannelData &&
            (!_deps.Registry.TryGetDefinition(workerId, out var def) || def.ConnectorConfig.GetValueOrDefault("tunnel_type") is null or "terminal");
        if (!_deps.Hub.Conn.TryAppendWorkerEvent(workerId, worker, "term", new Dictionary<string, object?> { ["data"] = text }, shareScreen: share))
        {
            return false;
        }

        await _deps.Hub.Conn.BroadcastToBrowsersAsync(
            workerId,
            new Dictionary<string, object?>
            {
                ["type"] = "term",
                ["data"] = text,
                ["ts"] = _clock.Wall(),
            },
            cancellationToken).ConfigureAwait(false);
        return true;
    }

    /// <summary>
    /// The message of an HTTP frame, as it goes to the viewers. One that they could not
    /// read is refused: no object, a number that is not finite, half of a character, or
    /// nested too deep or too long. So is one that is not about HTTP: browsers would take
    /// it for a frame of the server's own, such as who has taken over the session.
    /// </summary>
    private static Dictionary<string, object?> HttpMessage(byte[] payload)
    {
        var message = TunnelCodec.DecodeControl(payload);
        if (message.GetValueOrDefault("type", "http") is not string type || !type.StartsWith("http", StringComparison.Ordinal))
        {
            throw new FormatException("not a message about HTTP");
        }

        message["_channel"] = "http";
        new ControlFrameDecoder().Feed(ControlChannelCodec.EncodeControlFrame(message));
        return message;
    }

    private async Task<bool> HandleTunnelControlAsync(
        string workerId,
        IWorkerWs worker,
        byte[] payload,
        CancellationToken cancellationToken)
    {
        Dictionary<string, object?> msg;
        try
        {
            msg = TunnelCodec.DecodeControl(payload);
        }
        catch
        {
            return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
        }

        var mtype = msg.GetValueOrDefault("type") as string;
        if (mtype == "open")
        {
            // As after a worker's hello: it may not lower what an operator has decided, and
            // whoever watches is told, or a page would not know that it may type now.
            if (msg.GetValueOrDefault("input_mode", InputModes.Open) is InputModes.Hijack or InputModes.Open)
            {
                var mode = (string)msg.GetValueOrDefault("input_mode", InputModes.Open)!;
                if (ExternalSession(workerId)) mode = "hijack";
                var (current, applied) = _deps.Hub.Conn.SetWorkerHelloFrame(workerId, worker, mode);
                if (applied) await _deps.Hub.Conn.BroadcastHijackStateAsync(workerId, cancellationToken).ConfigureAwait(false);
                return current;
            }
        }
        else if (mtype == "snapshot")
        {
            // The screen of a tunnel is one like any worker's, with its prompt.
            if (WorkerFrame.Build(msg, _clock.Wall(), out var wrong) is not { } snap)
            {
                _deps.Hub.Log("warning", $"tunnel_bad_snapshot worker_id={workerId} error={wrong}");
                return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
            }

            if (_deps.Hub.OutputPolicyGate is not null) snap.Remove("ansi_repaint");
            if (_deps.Hub.Conn.CommitSnapshot(workerId, worker, snap) is not { } committed) return false;
            await _deps.Hub.Conn.BroadcastToBrowsersAsync(workerId, committed, cancellationToken)
                .ConfigureAwait(false);
            return true;
        }

        return _deps.Hub.Conn.TryAcceptWorkerFrame(workerId, worker);
    }
}
