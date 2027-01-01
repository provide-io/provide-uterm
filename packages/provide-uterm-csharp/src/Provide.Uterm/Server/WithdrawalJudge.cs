//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Server;

/// <summary>
/// Judges once more whoever has something open, as if they came now. Port of
/// <c>server/withdrawal_judge.py</c>.
///
/// What they came with is not sent again: it is looked up what became of it. A link is good as
/// long as the session has the token it was made of, and an API key as long as it was not
/// revoked; both until they expire. The token of a tunnel's agent lets nobody in once it has
/// expired, and whoever is in stays until it is taken back. Whoever is left is asked the same as
/// at the door. The end of a sign-in ends whatever it opened, for there may be a new one, and
/// only whoever comes back can say so.
/// </summary>
internal sealed class SessionJudge(
    AuthorizationService authz,
    Func<string, SessionDefinition?> definition,
    Func<Principal, SessionDefinition?, (string? Role, bool OnlyWatches)> terminalRole,
    MemoryTunnelStore tunnels,
    ApiKeyStore apiKeys,
    IClock clock) : IJudge
{
    /// <summary>How many are judged at once: a policy engine is asked about each.</summary>
    private const int AtOnce = 32;
    private const string SubjectOfKey = "apikey:";
    private static readonly string[] Roles = ["viewer", "operator", "admin"];

    private readonly SemaphoreSlim _room = new(AtOnce, AtOnce);

    /// <summary>How much somebody may of what they have open.</summary>
    private enum May
    {
        All,
        Less,
        Nothing,
    }

    /// <summary>What became of what somebody came with.</summary>
    private sealed record Left(Principal? Principal, bool LinkGone, bool KeyGone)
    {
        internal bool IsLess => LinkGone || KeyGone;
    }

    public bool LetIn(Visit visit) => visit.Grounds switch
    {
        var agent when visit.Door == Door.Agent => agent.AgentToken is not null,
        { Principal: null } => false,
        var somebody => visit.Door != Door.Terminal || somebody.Role is not null,
    };

    public bool Lost(Visit visit)
    {
        if (visit.Door == Door.Agent)
        {
            return !TunnelTokens.VerifyToken(visit.Grounds.AgentToken, tunnels.GetToken(visit.SessionId)?.WorkerTokenHash);
        }

        return LeftOf(visit.SessionId, visit.Grounds).IsLess || SignInEnd(visit.Grounds) <= clock.Wall();
    }

    public bool CutOff(Visit visit) =>
        visit.Door != Door.Agent
        && visit.Grounds.Principal is { } principal
        && authz.ShareViewerRevoked(principal, visit.SessionId);

    /// <summary>Only deadlines already past at the start were covered by this check.</summary>
    public double GoodForSeconds(Visit visit, double? checkedAt = null)
    {
        if (visit.Door == Door.Agent) return double.PositiveInfinity;
        var started = checkedAt ?? clock.Wall();
        var grounds = visit.Grounds;
        var ends = new[] { LinkEnd(visit.SessionId, grounds), KeyEnd(grounds), SignInEnd(grounds) };
        var next = ends.Where(end => end > started).DefaultIfEmpty(double.PositiveInfinity).Min();
        return Math.Max(0, next - clock.Wall());
    }

    public async Task<End?> JudgeAsync(Visit visit)
    {
        if (visit.Door == Door.Agent) return Lost(visit) ? End.Tunnel : null;
        var grounds = visit.Grounds;
        var left = LeftOf(visit.SessionId, grounds);
        if (CutOff(visit)) return End.Link;
        if (SignInEnd(grounds) <= clock.Wall()) return End.SignedOut;
        var ended = left.LinkGone ? End.Link : End.Changed;
        if (left.Principal is null) return ended with { Status = 401, Detail = "authentication required" };
        await _room.WaitAsync().ConfigureAwait(false);
        try
        {
            // An engine is waited for, and not on a thread that others wait for.
            return authz.AsksAnEngine
                ? await Task.Factory.StartNew(
                    () => Ask(visit, grounds, left, ended),
                    CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default).ConfigureAwait(false)
                : Ask(visit, grounds, left, ended);
        }
        finally
        {
            _room.Release();
        }
    }

    /// <summary>When the sign-in ends; infinity if nobody knows of an end.</summary>
    private static double SignInEnd(Grounds grounds) => grounds.Principal?.SignedInUntil ?? double.PositiveInfinity;

    /// <summary>When the link ends that they came with: never without one, long ago if it was taken back.</summary>
    private double LinkEnd(string sessionId, Grounds grounds)
    {
        if (grounds.Principal?.Link is not { } link) return double.PositiveInfinity;
        var tokens = tunnels.GetToken(sessionId);
        var hash = link.TunnelShareRole == "viewer" ? tokens?.ShareTokenHash : tokens?.ControlTokenHash;
        return TunnelTokens.VerifyToken(grounds.LinkToken, hash) ? tokens!.ExpiresAt : double.NegativeInfinity;
    }

    private double KeyEnd(Grounds grounds)
    {
        if (grounds.Principal?.SubjectId is not { } subject || !subject.StartsWith(SubjectOfKey, StringComparison.Ordinal))
        {
            return double.PositiveInfinity;
        }

        // A key is never forgotten here: one that is not known is a name that an identity
        // provider gave somebody.
        return apiKeys.Find(subject[SubjectOfKey.Length..]) switch
        {
            null => double.PositiveInfinity,
            { Revoked: true } => double.NegativeInfinity,
            var key => key.ExpiresAt ?? double.PositiveInfinity,
        };
    }

    private Left LeftOf(string sessionId, Grounds grounds)
    {
        var (principal, now) = (grounds.Principal!, clock.Wall());
        var linkGone = LinkEnd(sessionId, grounds) <= now;
        var keyGone = KeyEnd(grounds) <= now;
        var link = linkGone ? null : principal.Link;
        var left = keyGone ? (link is null ? null : Principal.WithOnly(link))
            : linkGone && principal.IsOnlyALink ? null
            : principal.With(link);
        return new Left(left, linkGone, keyGone);
    }

    private End? Ask(Visit visit, Grounds grounds, Left left, End ended)
    {
        var principal = left.Principal!;
        var session = definition(visit.SessionId);

        // The session was deleted. Nothing more comes of it, and one that is made with its id
        // ends what is still open.
        if (session is null && !grounds.Adhoc) return left.IsLess ? ended : null;
        var (may, unanswered) = WebhookAuthorizationProvider.Listening(() => MayStill(visit.Door, grounds, principal, session));
        if (may != May.All && unanswered is not null)
        {
            // Where something is gone for certain, nobody says that the rest is enough. Whoever
            // has a right of their own comes back once there is an answer.
            return left.IsLess ? End.Unanswered : throw new NoAnswerException(unanswered);
        }

        // Whoever may do less comes back and gets that, also when it was a link that gave more.
        return may == May.All ? null
            : may == May.Less ? End.Changed
            : session is null || authz.CanKnowOf(principal, session) ? ended
            // What a request is answered now is what the next one will be.
            : ended with { Status = 404, Detail = $"unknown session: {visit.SessionId}" };
    }

    /// <summary>How much of what was let in on <paramref name="grounds"/> has <paramref name="principal"/> may have.</summary>
    private May MayStill(Door door, Grounds grounds, Principal principal, SessionDefinition? session)
    {
        // Whether they were told of the people in the session, as nobody is who only watches a public one.
        var wasAmongThem = grounds.OnlyWatches == false;
        if (door == Door.Terminal)
        {
            var (role, onlyWatches) = terminalRole(principal, session);
            if (role is null) return May.Nothing;
            var lower = Array.IndexOf(Roles, role) < Array.IndexOf(Roles, grounds.Role);
            return lower || (onlyWatches && wasAmongThem) ? May.Less : May.All;
        }

        // Only a terminal is opened of a worker that no session describes.
        if (door == Door.Reader)
        {
            if (!authz.CanReadSession(principal, session!)) return May.Nothing;
            return !wasAmongThem || authz.Reaches(principal, session!) ? May.All : May.Less;
        }

        if (door == Door.Console && !authz.HasCapability(principal, CapAttach)) return May.Nothing;
        return authz.CanDriveSession(principal, session!, CapDrive) ? May.All : May.Nothing;
    }

    /// <summary>What it takes to see a console, besides driving its session.</summary>
    internal const string CapAttach = "graphical.session.attach";

    internal const string CapDrive = "session.control.hijack";
}
