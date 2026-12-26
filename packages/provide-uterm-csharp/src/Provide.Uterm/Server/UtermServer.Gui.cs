//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Http;
using Provide.Uterm.Gui;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Server;

/// <summary>GUI REST handlers — path-compatible with packages/provide-uterm-go/server/bridge_rest.go.</summary>
public sealed partial class UtermServer
{
    // What a refused or failed attach tells the caller, matching the reference's
    // ATTACH_EGRESS_REFUSED / ATTACH_RFB_FAILED. Fixed text on purpose: the
    // caller named a target id, not a host, so the egress guard's reason (which
    // host, and whether it resolved to metadata or an internal range) and the
    // socket error (which address and port refused) describe the operator's
    // network, not the request. Both are logged with the target id instead.
    internal const string AttachEgressRefused = "invalid endpoint: the target's host is not an allowed destination";
    internal const string AttachRfbFailed = "rfb connect failed: the console did not accept a session";

    // Any other attach fault (a target-store error, say) is the server's, and its
    // message can name the store's address: fixed text out, exception to the log.
    // The reference lets these reach the framework's generic 500.
    internal const string AttachFailed = "attach failed: internal error";

    private static readonly Provide.Telemetry.Logger GuiLog =
        Provide.Telemetry.ProvideTelemetry.GetLogger("provide.uterm.server.gui");

    private async Task<IResult> HandleGuiAttach(HttpContext ctx, string workerId)
    {
        if (!SafeId.IsMatch(workerId)) return DetailError(422, "invalid worker_id");
        using var life = _deps.Hub.Registry.WatchSession(workerId);
        var (p, authError) = await RequireHubAuthz(ctx, workerId, "session.control.hijack").ConfigureAwait(false);
        if (authError is not null) return authError;
        if (!_deps.Authz.HasCapability(p, "graphical.session.attach"))
        {
            return DetailError(403, "insufficient privileges");
        }

        var body = await ReadJsonObject(ctx).ConfigureAwait(false) ?? [];
        var targetId = Str(body, "target_id");
        if (string.IsNullOrWhiteSpace(targetId))
        {
            return DetailError(422, "target_id is required for gui attach");
        }

        IGraphicalSession session;
        try
        {
            if (!GraphicalTargetScope.TryForTenant(p.TenantId ?? string.Empty, out var scope))
            {
                return DetailError(403, "graphical target access denied");
            }

            var target = await _deps.GraphicalTargets.GetAsync(scope, targetId);
            if (target is null)
            {
                return DetailError(404, "target not found");
            }

            var protocol = target.Protocol.Trim().ToLowerInvariant();
            if (protocol == GraphicalTargetConstants.ProtocolMemory)
            {
                session = new MemoryGraphicalSession(Math.Max(1, target.Width), Math.Max(1, target.Height));
            }
            else if (protocol == GraphicalTargetConstants.ProtocolRfb)
            {
                var (rfbHost, rfbPort) = GraphicalTargetParsing.ParseRfbEndpoint(target.Endpoint);
                System.Net.IPAddress[] addresses;
                try
                {
                    // Connector-grade egress: cloud-metadata always blocked.
                    // Private/loopback follows block_private_connector_targets so
                    // internal RFB targets remain usable when the flag is off.
                    var blockPrivate = _deps.Config.Security.BlockPrivateConnectorTargets;
                    addresses = await EgressGuard
                        .AssertConnectorTargetAllowedAsync(rfbHost, blockPrivate, ctx.RequestAborted)
                        .ConfigureAwait(false);
                }
                catch (Exception ex)
                {
                    GuiLog.Info("gui_attach_egress_blocked", new Dictionary<string, object?>
                    {
                        ["target"] = target.TargetId,
                        ["host"] = rfbHost,
                        ["reason"] = ex.Message,
                    });
                    return DetailError(403, AttachEgressRefused);
                }

                var client = new Vnc.RfbClient();
                using var limit = CancellationTokenSource.CreateLinkedTokenSource(ctx.RequestAborted);
                limit.CancelAfter(ConsoleHandshakeTimeout);
                try
                {
                    var tcp = await RfbDialer(addresses, rfbPort, limit.Token).ConfigureAwait(false);
                    await client.StartAsync(tcp, limit.Token).ConfigureAwait(false);
                }
                catch (Exception ex)
                {
                    GuiLog.Info("gui_attach_rfb_failed", new Dictionary<string, object?>
                    {
                        ["target"] = target.TargetId,
                        ["error"] = ex.Message,
                    });
                    return DetailError(502, AttachRfbFailed);
                }

                session = client;
            }
            else if (protocol == GraphicalTargetConstants.ProtocolLitevirt)
            {
                // litevirt targets are a canonical protocol, but this C# port ships
                // no litevirt (gRPC) client — attach is not supported here.
                return DetailError(501, "graphical protocol not supported: litevirt");
            }
            else
            {
                return DetailError(501, "graphical protocol not supported: " + protocol);
            }

            if (!_deps.Hub.Registry.Attach(life, session)) return BridgeError(404, "session not found");
        }
        catch (ArgumentOutOfRangeException ex)
        {
            return DetailError(422, ex.Message);
        }
        catch (ArgumentException ex)
        {
            return DetailError(422, ex.Message);
        }
        catch (GraphicalTargetException ex)
        {
            return GraphicalRouteError(ex);
        }
        catch (Exception ex)
        {
            GuiLog.Error("gui_attach_failed", new Dictionary<string, object?>
            {
                ["worker_id"] = workerId,
                ["target"] = targetId,
                ["error"] = ex.Message,
            });
            return DetailError(500, AttachFailed);
        }

        return Results.Json(new { ok = true, target_id = targetId }, JsonOpts);
    }

    private async Task<IResult> HandleGuiScreenshot(HttpContext ctx, string workerId, string hijackId)
    {
        var (leased, early) = await RequireLeasedConsoleAsync(ctx, workerId, hijackId, "session.read").ConfigureAwait(false);
        if (early is not null) return early;
        var (hs, gui) = leased;
        var img = gui.Screenshot();
        var png = Png.EncodeRgba(img.Width, img.Height, img.Pixels);
        var leaseExpires = _clock.Wall() + (hs.LeaseExpiresAt - _clock.Monotonic());
        return Results.Json(new
        {
            ok = true,
            worker_id = workerId,
            hijack_id = hijackId,
            screenshot = Convert.ToBase64String(png),
            lease_expires_at = leaseExpires,
        }, JsonOpts);
    }

    private async Task<IResult> HandleGuiClick(HttpContext ctx, string workerId, string hijackId)
    {
        var (sess, early) = await RequireGraphicalSessionAsync(ctx, workerId, hijackId).ConfigureAwait(false);
        if (early is not null) return early;
        var body = await ReadJsonObject(ctx).ConfigureAwait(false) ?? [];
        var x = Int(body, "x", 0);
        var y = Int(body, "y", 0);
        var button = Str(body, "button", "left");
        byte mask = button switch
        {
            "left" => 1,
            "middle" => 2,
            "right" => 4,
            _ => 0,
        };
        if (mask == 0)
        {
            return DetailError(422, "invalid button: must be left, middle, or right");
        }

        sess!.InjectPointer(x, y, mask);
        sess.InjectPointer(x, y, 0);
        return Used(ctx, workerId, hijackId);
    }

    private async Task<IResult> HandleGuiType(HttpContext ctx, string workerId, string hijackId)
    {
        var (sess, early) = await RequireGraphicalSessionAsync(ctx, workerId, hijackId).ConfigureAwait(false);
        if (early is not null) return early;
        var body = await ReadJsonObject(ctx).ConfigureAwait(false) ?? [];
        var text = Str(body, "text");
        foreach (var ch in text)
        {
            sess!.InjectKey((uint)ch, true);
            sess.InjectKey((uint)ch, false);
        }

        return Used(ctx, workerId, hijackId);
    }

    private async Task<IResult> HandleGuiKey(HttpContext ctx, string workerId, string hijackId)
    {
        var (sess, early) = await RequireGraphicalSessionAsync(ctx, workerId, hijackId).ConfigureAwait(false);
        if (early is not null) return early;
        var body = await ReadJsonObject(ctx).ConfigureAwait(false) ?? [];
        var keyName = Str(body, "key_name");
        uint sym = keyName switch
        {
            "Enter" => 0xFF0D,
            "Tab" => 0xFF09,
            "Esc" => 0xFF1B,
            "Backspace" => 0xFF08,
            "Up" => 0xFF52,
            "Down" => 0xFF54,
            "Left" => 0xFF51,
            "Right" => 0xFF53,
            _ => 0,
        };
        sess!.InjectKey(sym, true);
        sess.InjectKey(sym, false);
        return Used(ctx, workerId, hijackId);
    }

    private async Task<IResult> HandleGuiDrag(HttpContext ctx, string workerId, string hijackId)
    {
        var (sess, early) = await RequireGraphicalSessionAsync(ctx, workerId, hijackId).ConfigureAwait(false);
        if (early is not null) return early;
        var body = await ReadJsonObject(ctx).ConfigureAwait(false) ?? [];
        var startX = Int(body, "start_x", 0);
        var startY = Int(body, "start_y", 0);
        var endX = Int(body, "end_x", 0);
        var endY = Int(body, "end_y", 0);
        sess!.InjectPointer(startX, startY, 1);
        sess.InjectPointer(endX, endY, 1);
        sess.InjectPointer(endX, endY, 0);
        return Used(ctx, workerId, hijackId);
    }

    /// <summary>The answer to whoever drove the console, whose lease lasts as long as the sign-in he came with.</summary>
    private IResult Used(HttpContext ctx, string workerId, string hijackId)
    {
        CarryOver(ctx, workerId, hijackId);
        return Results.Json(new { ok = true }, JsonOpts);
    }

    private async Task<(IGraphicalSession? Session, IResult? Error)> RequireGraphicalSessionAsync(
        HttpContext ctx, string workerId, string hijackId)
    {
        var (leased, error) = await RequireLeasedConsoleAsync(ctx, workerId, hijackId, "session.control.hijack").ConfigureAwait(false);
        return (leased.Console, error);
    }

    /// <summary>
    /// The lease and the console it covers. Reading the console and driving it are
    /// both bound to the principal that holds the lease, not to whoever knows its id.
    /// </summary>
    private async Task<((HijackSession Lease, IGraphicalSession Console) Leased, IResult? Error)> RequireLeasedConsoleAsync(
        HttpContext ctx, string workerId, string hijackId, string capability)
    {
        if (!ValidateIds(workerId, hijackId, out var err)) return (default, err);
        var (p, authError) = await RequireHubAuthz(ctx, workerId, capability).ConfigureAwait(false);
        if (authError is not null) return (default, authError);

        var hs = _deps.Hub.GetRestSession(workerId, hijackId);
        if (hs is null)
        {
            return (default, BridgeError(404, "Invalid or expired hijack session."));
        }

        if (hs.AcquiredBy is not null && hs.AcquiredBy != p.Identity)
        {
            return (default, BridgeError(403, "hijack lease not owned by caller"));
        }

        var gui = _deps.Hub.Registry.Get(workerId)?.GraphicalSession;
        return gui is null
            ? (default, BridgeError(404, "No graphical session attached."))
            : ((hs, gui), null);
    }
}
