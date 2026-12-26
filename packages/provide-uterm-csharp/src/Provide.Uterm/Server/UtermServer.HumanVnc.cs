//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Policy;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Server;

/// <summary>
/// Human VNC WebSocket relay — path
/// <c>/worker/{workerId}/hijack/{hijackId}/gui/vnc</c>
/// (Go <c>ServeHumanRelay</c> semantics over raw RFB TCP, not litevirt gRPC).
/// </summary>
public sealed partial class UtermServer
{
    private static readonly StrictPolicyEngine HumanVncPolicy = new();

    /// <summary>
    /// Test seam: when set, used as the upstream duplex stream instead of dialing RFB.
    /// Lifetime (if returned) is disposed after the relay ends.
    /// </summary>
    internal Func<CancellationToken, Task<(Stream Stream, IAsyncDisposable? Lifetime)>>? HumanVncUpstreamFactory
    {
        get;
        set;
    }

    /// <summary>
    /// How a console is dialled: to the first of the already-checked addresses
    /// that accepts. A seam, so a test can see which address was dialled.
    /// </summary>
    internal Func<IPAddress[], int, CancellationToken, Task<TcpClient>> RfbDialer { get; set; } = DialFirstAsync;

    private static async Task<TcpClient> DialFirstAsync(IPAddress[] addresses, int port, CancellationToken ct)
    {
        var tcp = new TcpClient();
        try
        {
            await tcp.ConnectAsync(addresses, port, ct).ConfigureAwait(false);
            return tcp;
        }
        catch
        {
            tcp.Dispose();
            throw;
        }
    }

    /// <summary>How long a console may take to end its side of the connection.</summary>
    internal TimeSpan ConsoleEndTimeout { get; set; } = TimeSpan.FromSeconds(1);

    /// <summary>
    /// End the connection to a console in order. Closed while there is still picture to read,
    /// it is reset, and a reset takes with it what was written last: the releases of the keys
    /// and buttons that were held down.
    /// </summary>
    private async Task EndConsoleAsync(TcpClient console)
    {
        using (console)
        {
            using var limit = new CancellationTokenSource(ConsoleEndTimeout);
            try
            {
                console.Client.Shutdown(SocketShutdown.Send);
                var rest = new byte[64 * 1024];
                while (await console.Client.ReceiveAsync(rest, limit.Token).ConfigureAwait(false) > 0)
                {
                    // Nobody looks at it any more.
                }
            }
            catch (Exception error) when (error is SocketException or OperationCanceledException)
            {
                // It is gone already, or goes on drawing for ever.
            }
        }
    }

    private void MapHumanVncRoutes(WebApplication app)
    {
        app.Map("/worker/{workerId}/hijack/{hijackId}/gui/vnc", HandleHumanVnc);
    }

    /// <summary>
    /// Whether one more key, click or paste goes through: the role is right and the lease is
    /// still held. Whoever's lease has ended goes on watching.
    /// </summary>
    private bool MayInject(string workerId, string leaseId, string principalId, string role) =>
        _deps.Hub.GetRestSession(workerId, leaseId) is not null && HumanVncPolicy.CanInject(workerId, leaseId, role) is null;

    private async Task HandleHumanVnc(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err))
        {
            await err!.ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        using var life = _deps.Hub.Registry.WatchSession(workerId);
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!AuthorizeHub(p, workerId, "session.control.hijack", out err))
        {
            await err!.ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        // As for attaching to a console by request (HandleGuiAttach).
        if (!_deps.Authz.HasCapability(p, "graphical.session.attach"))
        {
            await DetailError(403, "insufficient privileges").ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        var hs = _deps.Hub.GetRestSession(workerId, hijackId);
        if (hs is null)
        {
            await BridgeError(404, "Invalid or expired hijack session.").ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        // Principal-bound: if lease is owned by someone else, refuse before upgrade.
        var role = ResolvePrincipalRole(p, workerId);
        if (role is null || (hs.AcquiredBy is not null && hs.AcquiredBy != p.SubjectId))
        {
            await BridgeError(403, "hijack lease not owned by caller").ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        // Fail-closed inject: only pass hijackId as lease when this principal owns it.
        var leaseId = hs.AcquiredBy is not null && hs.AcquiredBy == p.SubjectId
            ? hijackId
            : string.Empty;

        Stream? upstream = null;
        IAsyncDisposable? upstreamLife = null;
        TcpClient? tcp = null;
        try
        {
            if (HumanVncUpstreamFactory is not null)
            {
                (upstream, upstreamLife) = await HumanVncUpstreamFactory(ctx.RequestAborted)
                    .ConfigureAwait(false);
            }
            else
            {
                var dialed = await DialRfbUpstreamAsync(ctx, p).ConfigureAwait(false);
                if (dialed is null)
                {
                    return; // HTTP error already written
                }

                (tcp, upstream) = dialed.Value;
            }

            if (!ctx.WebSockets.IsWebSocketRequest)
            {
                ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
                return;
            }

            using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
            await RunHumanVncRelayAsync(
                    ws, upstream!, MayInject, workerId, leaseId, p.SubjectId, role, ctx.RequestAborted, life.Ended)
                .ConfigureAwait(false);
        }
        finally
        {
            if (upstreamLife is not null)
            {
                try { await upstreamLife.DisposeAsync().ConfigureAwait(false); }
                catch { /* best-effort */ }
            }
            else if (tcp is not null)
            {
                await EndConsoleAsync(tcp).ConfigureAwait(false);
            }
            else
            {
                try { upstream?.Dispose(); }
                catch { /* best-effort */ }
            }
        }
    }

    /// <summary>
    /// Dial RFB TCP for query <c>target_id</c>. Returns null after writing an HTTP error.
    /// </summary>
    private async Task<(TcpClient Tcp, Stream Stream)?> DialRfbUpstreamAsync(HttpContext ctx, Principal p)
    {
        var targetId = ctx.Request.Query["target_id"].ToString();
        if (string.IsNullOrWhiteSpace(targetId))
        {
            await DetailError(422, "target_id is required for vnc relay").ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        if (!GraphicalTargetScope.TryForTenant(p.TenantId ?? string.Empty, out var scope))
        {
            await DetailError(403, "graphical target access denied").ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        var target = await _deps.GraphicalTargets.GetAsync(scope, targetId);
        if (target is null)
        {
            await DetailError(404, "target not found").ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        var protocol = target.Protocol.Trim().ToLowerInvariant();
        if (protocol == GraphicalTargetConstants.ProtocolMemory)
        {
            await DetailError(501, "graphical protocol not supported for vnc relay: memory")
                .ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        if (protocol == GraphicalTargetConstants.ProtocolLitevirt)
        {
            await DetailError(501, "graphical protocol not supported: litevirt")
                .ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        if (protocol != GraphicalTargetConstants.ProtocolRfb)
        {
            await DetailError(501, "graphical protocol not supported: " + protocol)
                .ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        string rfbHost;
        int rfbPort;
        try
        {
            (rfbHost, rfbPort) = GraphicalTargetParsing.ParseRfbEndpoint(target.Endpoint);
        }
        catch (Exception ex)
        {
            await DetailError(422, ex.Message).ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        IPAddress[] addresses;
        try
        {
            var blockPrivate = _deps.Config.Security.BlockPrivateConnectorTargets;
            addresses = await EgressGuard.AssertConnectorTargetAllowedAsync(rfbHost, blockPrivate, ctx.RequestAborted)
                .ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            // Same fixed text as gui attach: the caller named a target id, not a
            // host, so the guard's reason is logged rather than returned.
            GuiLog.Info("gui_vnc_egress_blocked", new Dictionary<string, object?>
            {
                ["target"] = target.TargetId,
                ["host"] = rfbHost,
                ["reason"] = ex.Message,
            });
            await DetailError(403, AttachEgressRefused).ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }

        try
        {
            var tcp = await RfbDialer(addresses, rfbPort, ctx.RequestAborted).ConfigureAwait(false);
            return (tcp, tcp.GetStream());
        }
        catch (Exception ex)
        {
            GuiLog.Info("gui_vnc_rfb_failed", new Dictionary<string, object?>
            {
                ["target"] = target.TargetId,
                ["error"] = ex.Message,
            });
            await DetailError(502, AttachRfbFailed).ExecuteAsync(ctx).ConfigureAwait(false);
            return null;
        }
    }

    internal static async Task RunHumanVncRelayAsync(
        WebSocket ws,
        Stream upstream,
        RfbInputFilter.CanInject? canInject,
        string sessionId,
        string leaseId,
        string principalId,
        string principalRole,
        CancellationToken requestAborted,
        CancellationToken sessionEnded = default)
    {
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(requestAborted);
        var token = linked.Token;

        using var clientSrc = new WsBinaryReadStream(ws, token);
        using var clientDst = new WsBinaryWriteStream(ws, token);

        try
        {
            await HumanRelay.RelayAsync(
                    clientSrc, upstream, upstream, clientDst,
                    canInject, sessionId, leaseId, principalId, principalRole, token,
                    // Sent as soon as either direction ends, while the socket is still
                    // alive, so the client-side pump's parked receive completes with a
                    // close frame instead of being aborted out from under it.
                    onFirstCompletion: () => ws.State is WebSocketState.Open
                        ? ws.CloseOutputAsync(
                            WebSocketCloseStatus.NormalClosure,
                            sessionEnded.IsCancellationRequested ? "session ended" : "relay closed",
                            CancellationToken.None)
                        : Task.CompletedTask,
                    ended: sessionEnded)
                .ConfigureAwait(false);
        }
        catch (Exception)
        {
            // Relay ends on filter/network errors; close WS below.
        }
        finally
        {
            linked.Cancel(); // still in its using scope, so never disposed here

            if (ws.State is WebSocketState.Open or WebSocketState.CloseReceived)
            {
                try
                {
                    await ws.CloseAsync(
                            WebSocketCloseStatus.NormalClosure, "relay closed", CancellationToken.None)
                        .ConfigureAwait(false);
                }
                catch
                {
                    // best-effort
                }
            }
        }
    }

    /// <summary>
    /// The browser role a caller has on a worker, or null when it has none. One
    /// nobody registered a session for has no visibility to consult, so it is open
    /// only to a global admin (one whose grant names a session is not), or to
    /// everybody when <c>auth.allow_adhoc_browser_observers</c> says so.
    /// </summary>
    internal string? ResolvePrincipalRole(Principal p, string workerId)
    {
        if (_deps.Registry.TryGetDefinition(workerId, out var def))
        {
            return _deps.Authz.ResolveBrowserRole(p, def);
        }

        if (_deps.Authz.IsAdmin(p))
        {
            return "admin";
        }

        return !_deps.Config.Auth.AllowAdhocBrowserObservers ? null
            : p.Roles.Has("operator") ? "operator"
            : "viewer";
    }
}
