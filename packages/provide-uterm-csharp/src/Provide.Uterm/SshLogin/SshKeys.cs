//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ControlPlane;
using Provide.Uterm.Hub;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.SshLogin;

/// <summary>A key cannot be registered. The message is for whoever wanted to.</summary>
internal sealed class SshKeyRefusedException(string message) : Exception(message)
{
    /// <summary>The key is registered already. Whose it is, is not said.</summary>
    internal const string Taken = "this key is registered already";
}

/// <summary>
/// The registered keys of one server: whom each stands for, and for how long. A person's own
/// key follows their role and is good while they keep signing in; one that an admin gave them
/// is good until it expires, and never does more than the admin said. Port of
/// <c>server/ssh_keys.py</c>; the rules are in <c>docs/decisions/ard-ssh-gateway-login.md</c>.
/// </summary>
internal sealed class SshKeys(IEngine plane, int maxIdleDays, IClock clock)
{
    internal const int MaxPerSubject = 20;

    /// <summary>How many keys the server has room for.</summary>
    internal int Max { get; init; } = 100_000;

    /// <summary>How long a key that an admin gives somebody may be good for.</summary>
    internal const int MinLifetimeS = 60;
    internal const int MaxLifetimeS = 365 * DayS;

    // Why a key opens nothing.
    internal const string Unknown = "unknown_key";
    internal const string Expired = "expired_key";
    internal const string Idle = "idle_key";

    private const int DayS = 86_400;

    // A sign-in is written down at most this often while the role stays the same.
    private const int SeenEveryS = 60;

    /// <summary>For how many people at once it is remembered that their sign-in was written down.</summary>
    internal int SeenMax { get; init; } = 10_000;

    private static readonly string[] Ranks = ["viewer", "operator", "admin"];

    // One change at a time, or two that count the same keys would both fit.
    private readonly SemaphoreSlim _turn = new(1, 1);
    private readonly OrderedDictionary<(string? Tenant, string Subject), (string Role, double At)> _seen = [];

    /// <summary>The one role that says most about what <paramref name="roles"/> may do.</summary>
    internal static string HighestRole(IEnumerable<string> roles) => Ranks[Math.Max(0, roles.Max(role => (int?)Array.IndexOf(Ranks, role)) ?? 0)];

    internal static string LowerRole(string one, string other) => Ranks[Math.Min(Array.IndexOf(Ranks, one), Array.IndexOf(Ranks, other))];

    /// <summary>
    /// Whether a person stands behind <paramref name="principal"/>, with all that they may do.
    /// Not a link, an API key, an admin of one session alone, nor a token that was narrowed:
    /// what any of them was given must not outlive it as a key.
    /// </summary>
    internal static bool IsOrdinarySignIn(Principal principal) =>
        MayBeAPerson(principal.SubjectId)
        && !principal.IsOnlyALink
        && principal.TunnelShareRole is null
        && principal.AdminSessionScope is null
        && (principal.Scopes.Count == 0 || principal.Scopes.Has("*"));

    /// <summary>Whether that is the name of a person or a program, and of nothing that a server made.</summary>
    internal static bool MayBeAPerson(string subject) =>
        subject is not ("" or "anonymous")
        && !subject.StartsWith("share:", StringComparison.Ordinal)
        && !subject.StartsWith("apikey:", StringComparison.Ordinal);

    /// <summary>Why the key opens nothing now; null if it does.</summary>
    internal string? WhyRefused(SshKeyRecord? record)
    {
        if (record is null) return Unknown;
        var now = clock.Wall();
        if (record.ExpiresAt is { } end) return now >= end ? Expired : null;
        return now >= record.LastSeenAt + ((double)maxIdleDays * DayS) ? Idle : null;
    }

    /// <summary>Register <paramref name="key"/> for whoever signed in as <paramref name="principal"/>.</summary>
    internal Task<SshKeyRecord> AddOwnAsync(Principal principal, SshPublicKey key, string name) =>
        AddAsync(key, name, principal, principal.SubjectId, HighestRole(principal.Roles), null);

    /// <summary>Register <paramref name="key"/> for somebody in the tenant of <paramref name="admin"/>.</summary>
    internal Task<SshKeyRecord> AddForAsync(Principal admin, SshPublicKey key, string name, string subject, string role, int expiresInS) =>
        AddAsync(key, name, admin, subject, LowerRole(role, HighestRole(admin.Roles)), clock.Wall() + expiresInS);

    private async Task<SshKeyRecord> AddAsync(SshPublicKey key, string name, Principal by, string subject, string role, double? expiresAt)
    {
        var now = clock.Wall();
        var record = new SshKeyRecord
        {
            Fingerprint = key.Fingerprint,
            PublicKey = key.Text,
            KeyType = key.Type,
            Name = name,
            SubjectId = subject,
            TenantId = by.TenantId,
            Role = role,
            CreatedAt = now,
            CreatedBy = by.SubjectId,
            LastSeenAt = now,
            ExpiresAt = expiresAt,
        };
        return await StoreAsync(async store =>
        {
            if (await store.GetAsync(record.Fingerprint).ConfigureAwait(false) is not null) throw new SshKeyRefusedException(SshKeyRefusedException.Taken);
            if ((await store.ListAsync(record.TenantId, subject).ConfigureAwait(false)).Count >= MaxPerSubject)
            {
                throw new SshKeyRefusedException($"at most {MaxPerSubject} keys for one person");
            }

            if (await store.CountAsync().ConfigureAwait(false) >= Max) throw new SshKeyRefusedException("this server has no room for another key");
            await store.AddAsync(record).ConfigureAwait(false);
            return record;
        }).ConfigureAwait(false);
    }

    /// <summary>The person's own keys or, <paramref name="asAdmin"/>, all that they answer for: their tenant's, or everybody's.</summary>
    internal Task<IReadOnlyList<SshKeyRecord>> ListForAsync(Principal principal, bool asAdmin) => StoreAsync(store =>
        !asAdmin ? store.ListAsync(principal.TenantId, principal.SubjectId)
        : principal.TenantId is null ? store.ListEveryAsync()
        : store.ListAsync(principal.TenantId));

    /// <summary>
    /// Remove a key that is <paramref name="principal"/>'s own or, <paramref name="asAdmin"/>,
    /// one that they answer for; null if there is none.
    /// </summary>
    internal Task<SshKeyRecord?> RemoveAsync(string fingerprint, Principal principal, bool asAdmin) => StoreAsync(async store =>
    {
        if (await store.GetAsync(fingerprint).ConfigureAwait(false) is not { } record) return null;
        var isOwn = record.TenantId == principal.TenantId && record.SubjectId == principal.SubjectId;
        if (!isOwn && !(asAdmin && (principal.TenantId is null || principal.TenantId == record.TenantId))) return null;
        await store.DeleteAsync(fingerprint).ConfigureAwait(false);
        return record;
    });

    /// <summary>The key, and why it opens nothing if so. If it is to be used, that is written down.</summary>
    internal Task<(SshKeyRecord? Record, string? Refused)> LookUpAsync(string fingerprint, bool use = false) => StoreAsync(async store =>
    {
        var record = await store.GetAsync(fingerprint).ConfigureAwait(false);
        var refused = WhyRefused(record);
        if (use && refused is null)
        {
            record = record! with { LastUsedAt = clock.Wall() };
            await store.UpdateAsync(record).ConfigureAwait(false);
        }

        return (record, refused);
    });

    /// <summary>Those of the keys that are registered.</summary>
    internal Task<Dictionary<string, SshKeyRecord>> LookUpAllAsync(IEnumerable<string> fingerprints) => StoreAsync(async store =>
    {
        var found = new Dictionary<string, SshKeyRecord>(StringComparer.Ordinal);
        foreach (var fingerprint in fingerprints)
        {
            if (await store.GetAsync(fingerprint).ConfigureAwait(false) is { } record) found[fingerprint] = record;
        }

        return found;
    });

    /// <summary>
    /// Let the keys of <paramref name="principal"/> follow the person. A key that an admin gave
    /// somebody is only ever lowered to their role: it says what the admin allowed, and the
    /// person's rise does not widen it.
    /// </summary>
    internal async Task SignedInAsync(Principal principal)
    {
        if (!IsOrdinarySignIn(principal)) return;
        var (role, now) = (HighestRole(principal.Roles), clock.Wall());
        var person = (principal.TenantId, principal.SubjectId);
        lock (_seen)
        {
            if (_seen.TryGetValue(person, out var last) && last.Role == role && now < last.At + SeenEveryS) return;
        }

        await StoreAsync(async store =>
        {
            foreach (var record in await store.ListAsync(principal.TenantId, principal.SubjectId).ConfigureAwait(false))
            {
                var updated = record.ExpiresAt is null ? role : LowerRole(role, record.Role);
                await store.UpdateAsync(record with { Role = updated, LastSeenAt = now }).ConfigureAwait(false);
            }

            return true;
        }).ConfigureAwait(false);
        lock (_seen)
        {
            _seen.Remove(person);
            _seen[person] = (role, now);
            if (_seen.Count > SeenMax) _seen.RemoveAt(0);
        }
    }

    private async Task<T> StoreAsync<T>(Func<ISshKeyStore, Task<T>> work)
    {
        await _turn.WaitAsync().ConfigureAwait(false);
        try
        {
            return await plane.InTransactionAsync(own => work(own.SshKeys())).ConfigureAwait(false);
        }
        finally
        {
            _turn.Release();
        }
    }
}
