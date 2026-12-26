//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.AspNetCore.Routing;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Server;

/// <summary>
/// Ends the sockets and the answers whose right has ended. Port of <c>app/open_doors.py</c>;
/// the rules are in <see cref="Visits"/>.
/// </summary>
public sealed partial class UtermServer
{
    private static readonly object VisitKey = new();

    private readonly Visits _visits;

    /// <summary>What is open (tests).</summary>
    internal Visits OpenVisits => _visits;

    /// <summary>
    /// How long a socket that was closed gets to agree to it before it is aborted, so that
    /// one that ignores the close neither stays registered nor holds a quota slot.
    /// </summary>
    internal static TimeSpan ViewerCloseGrace { get; set; } = TimeSpan.FromSeconds(2);

    /// <summary>The kind of door that a route is, in its metadata.</summary>
    private sealed record OpenDoor(Door Door);

    private Visits WatchOver() => new(
        new SessionJudge(
            _deps.Authz,
            id => _deps.Registry.TryGetDefinition(id, out var def) ? def : null,
            RoleAtTerminal,
            EnsureTunnelStore(),
            EnsureApiKeys(),
            _clock),
        _clock,
        (level, said) => _deps.Hub.Log(level, said));

    /// <summary>The visit that a request is, if it is one.</summary>
    private static Visit? VisitOf(HttpContext ctx) => ctx.Items[VisitKey] as Visit;

    /// <summary>Remember of a visit what it was let in as.</summary>
    private static void LetIn(HttpContext ctx, Func<Grounds, Grounds> how)
    {
        if (VisitOf(ctx) is { } visit) visit.Grounds = how(visit.Grounds);
    }

    /// <summary>
    /// Watch over whatever stays open. Before it is asked who is there, so that no change
    /// goes past somebody who is still at the door.
    /// </summary>
    private void WatchOpenDoors(WebApplication app) => app.Use(async (ctx, next) =>
    {
        if (ctx.GetEndpoint()?.Metadata.GetMetadata<OpenDoor>() is not { Door: var door })
        {
            await next(ctx).ConfigureAwait(false);
            return;
        }

        var values = ctx.Request.RouteValues;
        var visit = _visits.Open(new Visit((string)(values["workerId"] ?? values["sessionId"])!, door));
        ctx.Items[VisitKey] = visit;
        GuardedSocketFeature? sockets = null;
        if (ctx.Features.Get<IHttpWebSocketFeature>() is { IsWebSocketRequest: true } plain)
        {
            ctx.Features.Set<IHttpWebSocketFeature>(sockets = new GuardedSocketFeature(plain, visit, _visits));
        }

        try
        {
            await next(ctx).ConfigureAwait(false);
        }
        catch (Exception error) when (sockets?.Socket is not null && visit.End is not null)
        {
            _deps.Hub.Log("debug", $"withdrawal_interrupted session_id={visit.SessionId} door={visit.Door} error={error.GetType().Name}");
        }
        finally
        {
            _visits.Close(visit);
            if (sockets?.Socket is { } socket && visit.End is { } end)
            {
                await socket.TellAsync(end, ViewerCloseGrace).ConfigureAwait(false);
            }
        }
    });

    /// <summary>
    /// A request that waits before it says anything: it is judged as soon as something changes,
    /// and once more before its answer goes out. When it has to end, that is its answer.
    /// </summary>
    private async ValueTask<object?> WhileLetInAsync(EndpointFilterInvocationContext call, EndpointFilterDelegate next)
    {
        var ctx = call.HttpContext;
        var visit = VisitOf(ctx)!;
        var caller = ctx.RequestAborted;
        using var going = CancellationTokenSource.CreateLinkedTokenSource(caller, visit.EndedToken);
        _ = SettleOnceChangedAsync(visit);
        ctx.RequestAborted = going.Token;
        object? answer = null;
        try
        {
            answer = await next(call).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (visit.End is not null && !caller.IsCancellationRequested)
        {
            // Whoever made it was stopped: there is another answer.
        }
        finally
        {
            ctx.RequestAborted = caller;
        }

        if (answer is not IStatusCodeHttpResult { StatusCode: >= 400 }) await _visits.SettleAsync(visit).ConfigureAwait(false);
        return visit.End is { } end ? DetailError(end.Status, end.Detail) : answer;
    }

    private async Task SettleOnceChangedAsync(Visit visit)
    {
        await visit.Changed.WaitAsync(visit.Over).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
        if (!visit.Over.IsCancellationRequested) await _visits.SettleAsync(visit).ConfigureAwait(false);
    }

    /// <summary>
    /// Have the lease that <paramref name="ctx"/> has used last as long as the sign-in it came
    /// with, if that is a newer one of whoever has the lease. The lease is from now on held with
    /// all that came with the request, which was let in to drive the session: a link that came
    /// with the sign-in before counts no more.
    /// </summary>
    private static void CarryOver(Visits visits, Grounds newer, string workerId, string hijackId)
    {
        foreach (var visit in visits.Of(workerId))
        {
            if (visit.Grounds.HijackId != hijackId || !newer.Principal!.Outlasts(visit.Grounds.Principal!)) continue;
            visit.Grounds = newer with { HijackId = hijackId };
            visit.Change();
        }
    }

    private void CarryOver(HttpContext ctx, string workerId, string hijackId) =>
        CarryOver(_visits, GroundsOf(ctx), workerId, hijackId);

    /// <summary>Have the lease end when whoever took it with <paramref name="ctx"/> may no longer drive the session.</summary>
    private async Task EndWithTheRightAsync(HttpContext ctx, string workerId, string hijackId)
    {
        foreach (var other in _visits.Of(workerId))
        {
            if (other.Door == Door.Lease && other.IsGone()) _visits.Close(other);
        }

        var visit = _visits.Open(new Visit(workerId, Door.Lease)
        {
            Grounds = GroundsOf(ctx) with { HijackId = hijackId },
            IsGone = () => _deps.Hub.GetRestSession(workerId, hijackId) is null,
            WhenEnded = ended => _ = Task.Run(() => TakeBackAsync(ended)),
        });
        await _visits.SettleAsync(visit).ConfigureAwait(false);

        // Something may have changed while the lease was being taken.
        visit.Change();
    }

    private async Task TakeBackAsync(Visit lease)
    {
        await EndLeaseAsync(lease.SessionId, lease.Grounds.HijackId!, CancellationToken.None).ConfigureAwait(false);
        _visits.Close(lease);
    }

    /// <summary>Forget the tokens of tunnels, and the invites, that nobody comes in with any more.</summary>
    /// <remarks>
    /// Not those of a tunnel whose agent is there. It stays until its token is taken back, and
    /// that is seen by the token being gone.
    /// </remarks>
    internal void ForgetEndedTunnelTokens() => EnsureTunnelStore().ForgetEnded(
        _clock.Wall(), id => _visits.Of(id).Any(visit => visit.Door == Door.Agent));
}
