//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using Provide.Uterm.ControlPlane;
using Provide.Uterm.CtrlMsg;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Server;

/// <summary>State carried by one single-use browser resume token.</summary>
internal sealed record ResumeTokenSession(
    string Token,
    string WorkerId,
    string Role,
    string? Holder,
    double CreatedAt,
    double ExpiresAt)
{
    /// <summary>When it was issued, to tell its session from a later one of the same id.</summary>
    public required DateTimeOffset IssuedAt { get; init; }

    /// <summary>Done once its browser has gone and what that browser held is written down here.</summary>
    public TaskCompletionSource Detached { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public bool WasHijackOwner { get; set; }
    public long? OwnershipVersion { get; set; }
}

/// <summary>
/// Bounded, expiring, single-use resume tokens. They are in this process and, with a
/// control plane that outlives it, there as well, so that they hold over a restart.
/// </summary>
/// <param name="kept">The control plane that keeps them; null for none.</param>
internal sealed class ResumeTokenStore(
    IClock clock, int capacity = ResumeTokenStore.DefaultCapacity, Func<string>? tokenGenerator = null, IEngine? kept = null)
{
    internal const double LifetimeSeconds = 300;
    internal const int DefaultCapacity = 10_000;

    private readonly object _gate = new();
    private readonly Dictionary<string, ResumeTokenSession> _tokens = new(StringComparer.Ordinal);
    private readonly SortedSet<ResumeTokenSession> _expiryIndex = new(ExpiryComparer.Instance);
    private readonly int _capacity = Math.Max(1, capacity);
    private readonly Func<string> _tokenGenerator = tokenGenerator ?? GenerateToken;

    public int Count
    {
        get { lock (_gate) return _tokens.Count; }
    }

    internal int ExpiryIndexCount
    {
        get { lock (_gate) return _expiryIndex.Count; }
    }

    /// <summary>
    /// Whom a token is given to, or shown by: the person or, of somebody who did not sign in,
    /// the link. Written as the reference writes it, for both read one database.
    /// </summary>
    internal static string HolderOf(Principal principal, string linkToken)
    {
        object?[] holder = principal.IsOnlyALink
            ? ["link", TunnelTokens.HashToken(linkToken)]
            : [principal.Claims.GetValueOrDefault("iss"), principal.TenantId, principal.SubjectId];
        return $"[{string.Join(", ", holder.Select(part => CanonicalJson.Serialize(part)))}]";
    }

    public async Task<string> MintAsync(string workerId, string role, string? holder)
    {
        ResumeTokenSession session;
        lock (_gate)
        {
            var now = clock.Monotonic();
            SweepExpired(now);
            string token;
            do token = _tokenGenerator(); while (_tokens.ContainsKey(token));
            session = new ResumeTokenSession(token, workerId, role, holder, now, now + LifetimeSeconds) { IssuedAt = DateTimeOffset.UtcNow };
            Add(session);
        }

        await KeepAsync(async tokens =>
        {
            await tokens.CreateResumeTokenAsync(new ResumeTokenRecord
            {
                TokenValue = session.Token,
                SessionId = workerId,
                Role = role,
                Holder = holder,
                CreatedAt = Seconds(session.IssuedAt),
                ExpiresAt = Seconds(session.IssuedAt) + LifetimeSeconds,
            }).ConfigureAwait(false);
            return true;
        }).ConfigureAwait(false);
        return session.Token;
    }

    /// <summary>What a token stands for, without using it up.</summary>
    public async Task<ResumeTokenSession?> FindAsync(string token)
    {
        lock (_gate)
        {
            SweepExpired(clock.Monotonic());
            if (_tokens.TryGetValue(token, out var session)) return session;
        }

        return Known(await KeepAsync(tokens => tokens.GetResumeTokenAsync(token)).ConfigureAwait(false));
    }

    public async Task<ResumeTokenSession?> ConsumeAsync(string token)
    {
        // Where tokens are kept, it is there that one is used up once.
        var record = await KeepAsync(tokens => tokens.ConsumeResumeTokenAsync(token, Seconds(DateTimeOffset.UtcNow))).ConfigureAwait(false);
        if (kept is not null && record is null) return null;
        lock (_gate)
        {
            SweepExpired(clock.Monotonic());
            return _tokens.ContainsKey(token) || Known(record) is not null ? Take(token) : null;
        }
    }

    /// <summary>
    /// Note that a token's browser has gone, and which hijack it held. Here at once, before
    /// it is written down where tokens are kept.
    /// </summary>
    public async Task MarkDisconnectedAsync(string token, long? ownershipVersion = null)
    {
        lock (_gate)
        {
            if (_tokens.TryGetValue(token, out var session))
            {
                session.WasHijackOwner = ownershipVersion is not null;
                session.OwnershipVersion = ownershipVersion;
                session.Detached.TrySetResult();
            }
        }

        if (ownershipVersion is null) return;
        await KeepAsync(async tokens =>
        {
            if (await tokens.GetResumeTokenAsync(token).ConfigureAwait(false) is not { } record) return false;
            record.WasHijackOwner = true;
            await tokens.CreateResumeTokenAsync(record).ConfigureAwait(false);
            return true;
        }).ConfigureAwait(false);
    }

    public async Task RevokeAsync(string token)
    {
        lock (_gate) Take(token)?.Detached.TrySetResult();
        await KeepAsync(async tokens =>
        {
            await tokens.RevokeResumeTokenAsync(token, Seconds(DateTimeOffset.UtcNow)).ConfigureAwait(false);
            return true;
        }).ConfigureAwait(false);
    }

    /// <summary>Do <paramref name="work"/> where tokens are kept, if they are.</summary>
    private Task<T?> KeepAsync<T>(Func<ITokenStore, Task<T?>> work) =>
        kept is null ? Task.FromResult<T?>(default) : kept.InTransactionAsync(engine => work(engine.Tokens()));

    /// <summary>Take in a token of before a restart, whose browser has gone; null if it has expired.</summary>
    private ResumeTokenSession? Known(ResumeTokenRecord? record)
    {
        var left = record is null ? 0 : record.ExpiresAt - Seconds(DateTimeOffset.UtcNow);
        if (left <= 0) return null;
        lock (_gate)
        {
            if (_tokens.TryGetValue(record!.TokenValue, out var known)) return known;
            var now = clock.Monotonic();
            var session = new ResumeTokenSession(record.TokenValue, record.SessionId, record.Role, record.Holder, now, now + left)
            {
                IssuedAt = DateTimeOffset.UnixEpoch.AddSeconds(record.CreatedAt),
                WasHijackOwner = record.WasHijackOwner,
            };
            session.Detached.SetResult();
            Add(session);
            return session;
        }
    }

    private void Add(ResumeTokenSession session)
    {
        while (_tokens.Count >= _capacity) Take(_expiryIndex.Min!.Token);
        _tokens[session.Token] = session;
        _expiryIndex.Add(session);
    }

    private ResumeTokenSession? Take(string token)
    {
        if (!_tokens.Remove(token, out var session)) return null;
        _expiryIndex.Remove(session);
        return session;
    }

    private void SweepExpired(double now)
    {
        while (_expiryIndex.Min is { } oldest && oldest.ExpiresAt <= now) Take(oldest.Token);
    }

    private static double Seconds(DateTimeOffset at) => (at - DateTimeOffset.UnixEpoch).TotalSeconds;

    private sealed class ExpiryComparer : IComparer<ResumeTokenSession>
    {
        public static ExpiryComparer Instance { get; } = new();

        public int Compare(ResumeTokenSession? left, ResumeTokenSession? right)
        {
            if (ReferenceEquals(left, right)) return 0;
            if (left is null) return -1;
            if (right is null) return 1;
            var byExpiry = left.ExpiresAt.CompareTo(right.ExpiresAt);
            if (byExpiry != 0) return byExpiry;
            var byCreation = left.CreatedAt.CompareTo(right.CreatedAt);
            return byCreation != 0
                ? byCreation
                : StringComparer.Ordinal.Compare(left.Token, right.Token);
        }
    }

    private static string GenerateToken() =>
        Convert.ToHexString(RandomNumberGenerator.GetBytes(16)).ToLowerInvariant();
}
