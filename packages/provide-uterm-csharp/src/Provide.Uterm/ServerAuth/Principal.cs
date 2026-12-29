//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.ServerAuth;

/// <summary>Unordered string set used for roles/scopes/capabilities.</summary>
public sealed class StringSet : HashSet<string>
{
    public StringSet() : base(StringComparer.Ordinal) { }

    public StringSet(IEnumerable<string> items) : base(items, StringComparer.Ordinal) { }

    public static StringSet Of(params string[] items) => new(items);

    public bool Has(string item) => Contains(item);

    public IReadOnlyList<string> Sorted()
    {
        var list = this.ToList();
        list.Sort(StringComparer.Ordinal);
        return list;
    }
}

/// <summary>Resolved browser or API principal.</summary>
public sealed class Principal
{
    public required string SubjectId { get; set; }
    public string? TenantId { get; set; }
    public StringSet Roles { get; set; } = new();
    public StringSet Scopes { get; set; } = new();
    public Dictionary<string, object?> Claims { get; set; } = new();
    public string? DisplayName { get; set; }
    public string? AdminSessionScope { get; set; }

    /// <summary>
    /// What the link of a tunnel makes of its holder: <c>viewer</c> or <c>operator</c>.
    /// Such a grant ends with the tunnel's tokens and not with a viewer cutoff.
    /// </summary>
    public string? TunnelShareRole { get; init; }

    /// <summary>The SSH gateway through which they came, with a pass for the one session that they opened.</summary>
    public string? Gateway { get; init; }

    /// <summary>
    /// When the sign-in runs out that this came with, in seconds since 1970, and opens nothing
    /// more; null where the server does not know of an end.
    /// </summary>
    public double? SignedInUntil { get; init; }

    /// <summary>
    /// Whom the tunnel link makes of the caller that he holds besides, for the session that
    /// the request is about. It is good for the terminal: reading it and, for a control
    /// link, driving it. Everything else is judged by who the caller is, so whatever does
    /// not ask about a link does not honour one.
    /// </summary>
    public Principal? Link { get; private init; }

    /// <summary>Whether the caller holds a tunnel link and did not sign in.</summary>
    public bool IsOnlyALink => Link is not null && Link.SubjectId == SubjectId;

    /// <summary>Whoever holds <paramref name="link"/> and did not sign in: they go by its name, and have no role of their own.</summary>
    public static Principal WithOnly(Principal link) => new() { SubjectId = link.SubjectId, Link = link };

    /// <summary>
    /// Whoever signed in as this one and holds <paramref name="link"/>, or none. Somebody
    /// who did not sign in goes by the link's name, and by that alone.
    /// </summary>
    public Principal With(Principal? link) => link is not null && SubjectId == "anonymous"
        ? WithOnly(link)
        : new()
        {
            SubjectId = SubjectId,
            TenantId = TenantId,
            Roles = Roles,
            Scopes = Scopes,
            Claims = Claims,
            DisplayName = DisplayName,
            AdminSessionScope = AdminSessionScope,
            TunnelShareRole = TunnelShareRole,
            Gateway = Gateway,
            SignedInUntil = SignedInUntil,
            Link = link,
        };

    /// <summary>
    /// Whether this is a sign-in of the same person that ends later than <paramref name="other"/>.
    /// The same person is who has the same name in the same tenant by the word of the same
    /// issuer. One whose end is not known is not compared: it is of another kind.
    /// </summary>
    public bool Outlasts(Principal other) =>
        Identity == other.Identity
        && TenantId == other.TenantId
        && Equals(Claims.GetValueOrDefault("iss"), other.Claims.GetValueOrDefault("iss"))
        && SignedInUntil > other.SignedInUntil;

    public string Name => string.IsNullOrEmpty(DisplayName) ? SubjectId : DisplayName;

    /// <summary>What tells the principal from everybody else. A name alone does not: two tenants may both have an alice.</summary>
    public string Identity => IdentityIn(TenantId, SubjectId);

    /// <summary>The <see cref="Identity"/> of whoever goes by a name in a tenant.</summary>
    public static string IdentityIn(string? tenantId, string subjectId) => $"{tenantId}/{subjectId}";

    /// <summary>Whether the grant is good for this one session, which it names.</summary>
    public bool NamesSession(string sessionId) =>
        AdminSessionScope == sessionId || SubjectId.StartsWith($"share:{sessionId}:", StringComparison.Ordinal);

    public static Principal Anonymous() => new()
    {
        SubjectId = "anonymous",
        Roles = StringSet.Of("viewer"),
        Scopes = new StringSet(),
    };
}

/// <summary>Transport-agnostic request view for authenticators.</summary>
public sealed class AuthRequest
{
    public Dictionary<string, string> Headers { get; set; } = new(StringComparer.OrdinalIgnoreCase);
    public Dictionary<string, string> Cookies { get; set; } = new(StringComparer.Ordinal);
    public string SourceIp { get; set; } = "";

    public string Header(string key) =>
        Headers.TryGetValue(key, out var v) ? v : "";

    public string Cookie(string key) =>
        Cookies.TryGetValue(key, out var v) ? v.Trim() : "";
}

public interface IAuthenticator
{
    Task<Principal> AuthenticateAsync(AuthRequest request, CancellationToken cancellationToken = default);
}
