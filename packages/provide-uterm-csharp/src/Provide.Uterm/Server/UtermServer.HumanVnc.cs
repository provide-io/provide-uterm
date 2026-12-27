//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Defaults;
using Provide.Uterm.Hub;
using Provide.Uterm.Policy;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Server;

/// <summary>
/// Human VNC WebSocket relay — path
/// <c>/worker/{workerId}/hijack/{hijackId}/gui/vnc</c>
/// over raw RFB TCP or LiteVirt ProxyVNC.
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

    /// <summary>How long it may take to reach a console and to agree with it on a session.</summary>
    internal TimeSpan ConsoleHandshakeTimeout { get; set; } = TimeSpan.FromSeconds(TerminalDefaults.ConsoleHandshakeS);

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
        app.Map("/worker/{workerId}/hijack/{hijackId}/gui/vnc", HandleHumanVnc).WithMetadata(new OpenDoor(Door.Console));
    }

    /// <summary>
    /// Whether one more key, click or paste goes through: the role is right and the lease is
    /// still held. Whoever's lease has ended goes on watching.
    /// </summary>
    private bool MayInject(string workerId, string leaseId, string principalId, string role) =>
        _deps.Hub.GetRestSession(workerId, leaseId) is not null && HumanVncPolicy.CanInject(workerId, leaseId, role) is null;

    /// <summary>A console that cannot be had just now, by the code that a socket is closed with (RFC 6455's "try again later").</summary>
    private const WebSocketCloseStatus UpstreamUnavailable = (WebSocketCloseStatus)1013;

    private async Task HandleHumanVnc(HttpContext ctx, string workerId, string hijackId)
    {
        if (!ValidateIds(workerId, hijackId, out var err))
        {
            await err!.ExecuteAsync(ctx).ConfigureAwait(false);
            return;
        }

        using var life = _deps.Hub.Registry.WatchSession(workerId);
        var p = await Authenticate(ctx).ConfigureAwait(false);
        if (!ctx.WebSockets.IsWebSocketRequest)
        {
            ctx.Response.StatusCode = StatusCodes.Status400BadRequest;
            return;
        }

        // Accepted first, so that whoever is refused is told why: a page cannot read the
        // answer to a handshake.
        using var ws = await ctx.WebSockets.AcceptWebSocketAsync().ConfigureAwait(false);
        var role = RoleOf(p);
        if (ConsoleRefusal(p, role, workerId, hijackId, out var lease) is { } refusal)
        {
            GuiLog.Info("gui_vnc_denied", new Dictionary<string, object?>
            {
                ["worker_id"] = workerId,
                ["hijack_id"] = hijackId,
                ["reason"] = refusal,
            });
            // The viewer has to process the upgrade and the close together.
            // Aborting before it can acknowledge may reset even the HTTP response.
            await WebSocketCloseHandler.CloseAndTerminateAsync(ws, WebSocketCloseStatus.PolicyViolation, refusal, ViewerCloseGrace)
                .ConfigureAwait(false);
            return;
        }

        // Fail-closed inject: only pass hijackId as lease when this principal owns it.
        var leaseId = lease!.AcquiredBy is null ? string.Empty : hijackId;

        Stream? upstream = null;
        IAsyncDisposable? upstreamLife = null;
        TcpClient? tcp = null;
        try
        {
            try
            {
                if (HumanVncUpstreamFactory is not null)
                {
                    (upstream, upstreamLife) = await HumanVncUpstreamFactory(ctx.RequestAborted).ConfigureAwait(false);
                }
                else
                {
                    (upstream, tcp) = await DialRfbUpstreamAsync(ctx, p).ConfigureAwait(false);
                }
            }
            catch (Exception unavailable)
            {
                // The caller named a target id, not a host: what is wrong with it is logged.
                GuiLog.Info("gui_vnc_upstream_unavailable", new Dictionary<string, object?>
                {
                    ["worker_id"] = workerId,
                    ["target"] = ctx.Request.Query["target_id"].ToString(),
                    ["error"] = unavailable.Message,
                });
                await WebSocketCloseHandler.CloseAndTerminateAsync(ws, UpstreamUnavailable, "upstream unavailable", ViewerCloseGrace)
                    .ConfigureAwait(false);
                return;
            }

            await RunHumanVncRelayAsync(
                    ws, upstream, MayInject, workerId, leaseId, p.SubjectId, role, ctx.RequestAborted, life.Ended)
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
    /// Why the caller does not get the screen of a console, or null. He needs a role and the
    /// lease, and all that attaching to a console by request asks for (HandleGuiAttach): a
    /// lease does not stand for the rights, for it outlives the one that it was taken by.
    /// </summary>
    private string? ConsoleRefusal(Principal p, string role, string workerId, string hijackId, out HijackSession? lease)
    {
        // A policy service may take its time, so the lease is looked up after it has answered.
        var mayAttach = _deps.Authz.HasCapability(p, SessionJudge.CapAttach)
            && _deps.Registry.TryGetDefinition(workerId, out var def)
            && _deps.Authz.CanDriveSession(p, def, SessionJudge.CapDrive);
        lease = _deps.Hub.GetRestSession(workerId, hijackId);
        return role == "viewer" ? "insufficient privileges"
            : lease is null ? "invalid or expired hijack session"
            : lease.AcquiredBy is not null && lease.AcquiredBy != p.Identity ? "hijack lease not owned by caller"
            : mayAttach ? null
            : "insufficient privileges";
    }

    /// <summary>The highest role of whoever signed in, whichever session it is for.</summary>
    private static string RoleOf(Principal p) =>
        p.Roles.Has("admin") ? "admin" : p.Roles.Has("operator") ? "operator" : "viewer";

    /// <summary>Dial an RFB stream for query <c>target_id</c>, or throw with what is wrong with it.</summary>
    private async Task<(Stream Stream, TcpClient? Tcp)> DialRfbUpstreamAsync(HttpContext ctx, Principal p)
    {
        if (!GraphicalTargetScope.TryForTenant(p.TenantId ?? string.Empty, out var scope))
        {
            throw new InvalidOperationException("graphical target access denied");
        }

        var target = await _deps.GraphicalTargets.GetAsync(scope, ctx.Request.Query["target_id"].ToString())
            ?? throw new InvalidOperationException("target not found");
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(ctx.RequestAborted);
        limit.CancelAfter(ConsoleHandshakeTimeout);
        var dial = await ConsoleDialAsync(target, limit.Token).ConfigureAwait(false);
        return await dial(limit.Token).ConfigureAwait(false);
    }

    private delegate Task<(Stream Stream, TcpClient? Tcp)> DialConsole(CancellationToken ct);

    private async Task<DialConsole> ConsoleDialAsync(
        GraphicalTargetDefinition target, CancellationToken ct)
    {
        var (host, port) = target.Protocol switch
        {
            GraphicalTargetConstants.ProtocolLitevirt => GraphicalTargetParsing.ParseLitevirtEndpoint(target.Endpoint),
            GraphicalTargetConstants.ProtocolRfb => GraphicalTargetParsing.ParseRfbEndpoint(target.Endpoint),
            _ => throw new InvalidOperationException("graphical protocol not supported for vnc relay: " + target.Protocol),
        };
        var addresses = await EgressGuard.AssertConnectorTargetAllowedAsync(
            host, _deps.Config.Security.BlockPrivateConnectorTargets, ct).ConfigureAwait(false);
        if (target.Protocol == GraphicalTargetConstants.ProtocolLitevirt)
        {
            object? Field(string key) => target.Config.GetValueOrDefault(key) is System.Text.Json.JsonElement element
                ? ConfigValue(element) : target.Config.GetValueOrDefault(key);
            var machine = Field("vm_name") as string ?? "";
            var plain = Field("insecure_no_tls") is true;
            if (plain && !LitevirtStream.PlainAllowed(addresses)) throw new ArgumentException("insecure_no_tls requires loopback");
            return async token => (await LitevirtStream.OpenAsync(host, port, addresses, plain, machine, RfbDialer, token)
                .ConfigureAwait(false), null);
        }

        return async token =>
        {
            var tcp = await RfbDialer(addresses, port, token).ConfigureAwait(false);
            return (tcp.GetStream(), tcp);
        };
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
    /// The browser role a caller has on a worker, or null when it has none, and whether he is
    /// there to watch only. One nobody registered a session for has no visibility to consult
    /// and is of no tenant, so it is open only to an admin of the whole server (one whose
    /// grant names a session is not), or when
    /// <c>auth.allow_adhoc_browser_observers</c> says so to everybody, of whom those with a
    /// tenant at most watch.
    /// </summary>
    internal (string? Role, bool OnlyWatches) ResolvePrincipalRole(Principal p, string workerId) =>
        RoleAtTerminal(p, _deps.Registry.TryGetDefinition(workerId, out var def) ? def : null);

    private (string? Role, bool OnlyWatches) RoleAtTerminal(Principal p, SessionDefinition? def)
    {
        if (def is not null) return _deps.Authz.RoleAtTerminal(p, def);
        if (_deps.Authz.IsSystemAdmin(p)) return ("admin", false);
        if (!_deps.Config.Auth.AllowAdhocBrowserObservers) return (null, false);
        return p.TenantId is not null ? ("viewer", true)
            : (p.Roles.Has("operator") ? "operator" : "viewer", false);
    }
}
