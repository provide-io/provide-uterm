//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// Resolves a hostname to addresses. Injected so the guard can be tested without
/// a resolver, and so a deployment can supply one that goes somewhere specific.
/// </summary>
/// <remarks>
/// The Go port models the same seam as a <c>HostResolver</c> function type. It is
/// an interface here only because that is how the rest of this port spells its
/// seams (<c>IClock</c>, <c>ISessionRegistry</c>).
/// </remarks>
public interface IHostResolver
{
    /// <summary>
    /// Every address <paramref name="host"/> resolves to. Throwing, or returning
    /// nothing, is a refusal — never a pass (§5).
    /// </summary>
    Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default);
}

/// <summary>The production resolver: the platform DNS client.</summary>
public sealed class DnsHostResolver : IHostResolver
{
    public async Task<IReadOnlyList<IPAddress>> ResolveAsync(
        string host,
        CancellationToken cancellationToken = default) =>
        await Dns.GetHostAddressesAsync(host, cancellationToken).ConfigureAwait(false);
}

/// <summary>
/// The outcome of classifying one webhook destination.
/// </summary>
/// <param name="Allowed">Whether the destination may be used at all.</param>
/// <param name="Loopback">
/// Whether the destination is loopback, reported <em>independently</em> of
/// <paramref name="Allowed"/>. The delivery-time tunnel check (§4) needs to know
/// "this is loopback" even in the case where loopback is currently permitted,
/// which is precisely the case where <paramref name="Allowed"/> is true.
/// </param>
/// <param name="Reason">Why it was refused; empty when allowed.</param>
/// <param name="Addresses">
/// What was checked, and so the only thing a delivery may dial: resolving the
/// host again could answer differently. Empty when refused.
/// </param>
public sealed record WebhookEgressDecision(
    bool Allowed, bool Loopback, string Reason, IReadOnlyList<IPAddress> Addresses, bool ViaProxy = false);

/// <summary>
/// The SSRF egress guard for webhook destinations, implementing
/// <c>conformance/EGRESS_GUARD.md</c> §1, §2 and §5.
/// </summary>
/// <remarks>
/// <para>
/// A webhook destination is a URL the server fetches, chosen by whoever can
/// mutate a session. The server sits in a more privileged network position than
/// that caller: it can reach the metadata service, private admin ports, and
/// anything bound to loopback. Validating the destination is what stops the
/// caller borrowing that position.
/// </para>
/// <para>
/// Everything in §1 is refused with no key to re-open it. Loopback is the single
/// conditional case, because binding to <c>127.0.0.1</c> is itself an access
/// control — services listen there precisely so the network cannot reach them,
/// and skip authentication on that basis — so loopback SSRF converts
/// "unreachable" into "reachable" in a way that a private-range service, which
/// at least chose a routable interface, does not.
/// </para>
/// </remarks>
public sealed class WebhookEgressPolicy
{
    /// <summary>
    /// Hard bound on one resolution, so a slow or hostile resolver cannot stall
    /// registration. Matches the reference's <c>_REGISTER_DNS_TIMEOUT_S</c>.
    /// </summary>
    public static readonly TimeSpan DefaultResolveTimeout = TimeSpan.FromSeconds(2);

    /// <summary>The same bound for one delivery: the reference's <c>_DELIVERY_DNS_TIMEOUT_S</c>.</summary>
    public static readonly TimeSpan DeliveryResolveTimeout = TimeSpan.FromSeconds(5);

    private const string ReasonRequired = "url is required";
    private const string ReasonScheme = "url must be absolute http(s)";
    private const string ReasonLoopback = "loopback webhook destinations are not allowed";
    private const string ReasonNotAllowed = "webhook url host is not allowed";
    private const string ReasonUnresolvable = "webhook url host could not be resolved";

    private readonly IHostResolver _resolver;
    private readonly TimeSpan _resolveTimeout;

    /// <summary>
    /// Deliveries leave through <c>security.egress_proxy_url</c>. An address in the
    /// URL is checked all the same, but a name is not resolved: the proxy does that,
    /// and is responsible for refusing internal addresses.
    /// </summary>
    private readonly bool _viaProxy;

    public WebhookEgressPolicy(
        bool allowLoopbackDestinations,
        IHostResolver? resolver = null,
        TimeSpan? resolveTimeout = null,
        bool viaProxy = false)
    {
        _viaProxy = viaProxy;
        AllowLoopbackDestinations = allowLoopbackDestinations;
        _resolver = resolver ?? new DnsHostResolver();
        _resolveTimeout = resolveTimeout ?? DefaultResolveTimeout;
    }

    /// <summary>The effective permission this policy was built with (§3).</summary>
    public bool AllowLoopbackDestinations { get; }

    /// <summary>
    /// Classify a destination URL at registration. Never throws: the caller turns
    /// a refusal into a 422. It blocks, like the reference's
    /// <c>validate_webhook_url</c>: registering is an operator-rate REST call, the
    /// wait is bounded, and ASP.NET Core has no synchronization context to deadlock.
    /// </summary>
    public WebhookEgressDecision Classify(string? url) =>
        ClassifyAsync(url, _resolveTimeout).GetAwaiter().GetResult();

    /// <summary>
    /// Classify a destination URL, giving its resolver <paramref name="resolveTimeout"/>
    /// to answer. Never throws; at delivery a refusal is a dropped delivery with a counter.
    /// </summary>
    internal async Task<WebhookEgressDecision> ClassifyAsync(string? url, TimeSpan resolveTimeout)
    {
        if (string.IsNullOrWhiteSpace(url))
        {
            return Refuse(ReasonRequired);
        }

        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri) ||
            (uri.Scheme != Uri.UriSchemeHttp && uri.Scheme != Uri.UriSchemeHttps))
        {
            return Refuse(ReasonScheme);
        }

        if (_viaProxy)
        {
            if (WrittenHost.Addresses(WrittenHost.Of(url)) is not { } written)
            {
                return Refuse(ReasonNotAllowed);
            }

            // Loopback means this machine, not the proxy's, so it is dialled directly.
            var decision = CheckAddresses(written);
            return decision with { ViaProxy = decision is { Allowed: true, Loopback: false } };
        }

        // Trailing dots are stripped and the name lowercased before comparison:
        // `metadata.google.internal.` and `METADATA.GOOGLE.INTERNAL` name the
        // same host to a resolver, so a guard that compares the raw string is
        // bypassed by typing one extra character.
        // Never empty: System.Uri refuses an http(s) authority whose host is
        // empty or only dots/brackets, so the reference's "no host" refusal has
        // no input that reaches it here (the scheme refusal above covers them).
        var host = uri.DnsSafeHost.Trim().Trim('[', ']').TrimEnd('.').ToLowerInvariant();

        // Refused by name, before resolution. On GCE it answers with
        // 169.254.169.254 and would be caught below anyway, but the name is how
        // the attack is written, and a split-horizon resolver is free to answer
        // with something that classifies as public.
        if (host == "metadata.google.internal")
        {
            return Refuse(ReasonNotAllowed);
        }

        // `localhost` and `*.localhost` are loopback by definition (RFC 6761),
        // whatever the local resolver happens to say, so they are classified
        // rather than resolved.
        if (host == "localhost" || host.EndsWith(".localhost", StringComparison.Ordinal))
        {
            return CheckAddresses([IPAddress.Loopback, IPAddress.IPv6Loopback]);
        }

        if (IPAddress.TryParse(host, out var literal))
        {
            return CheckAddresses(new[] { literal });
        }

        // A DNS name: resolve it and check every answer (§5). This is what stops
        // rebinding-style SSRF, where a name the operator vouched for answers
        // with metadata or private space.
        IReadOnlyList<IPAddress> addresses;
        try
        {
            addresses = await HardTimeout.RunAsync(ct => _resolver.ResolveAsync(host, ct), resolveTimeout)
                .ConfigureAwait(false);
        }
        catch (Exception)
        {
            // Deliberately broad, and deliberately a refusal: a resolver that
            // fails, times out, or throws something unexpected leaves the
            // destination unclassified, and "unclassified" must never mean
            // "allowed". Fail closed.
            return Refuse(ReasonUnresolvable);
        }

        return addresses.Count == 0 ? Refuse(ReasonUnresolvable) : CheckAddresses(addresses);
    }

    /// <summary>
    /// The effective loopback permission (§3), computed from config in one place.
    /// </summary>
    /// <remarks>
    /// <para>
    /// <c>webhooks.allow_loopback_destinations</c> OR the server being bound to
    /// loopback. The bind term is there because the default bind <em>is</em>
    /// <c>127.0.0.1</c>: without it the default configuration listens only on
    /// loopback and refuses loopback webhook destinations, which protects
    /// nothing — no remote caller can reach the listener — at the cost of
    /// breaking every single-box deployment.
    /// </para>
    /// <para>
    /// Deriving permissiveness from the bind address is the established idiom
    /// here; <c>GatewayBindPolicy.IsLoopbackBindHost</c> already answers exactly
    /// this question (and answers <c>false</c> for <c>0.0.0.0</c> / <c>::</c>,
    /// which are bind wildcards and not loopback), so it is reused rather than
    /// re-implemented a second way that could drift from the first.
    /// </para>
    /// </remarks>
    public static bool EffectiveAllowLoopbackDestinations(UtermServerConfig cfg) =>
        cfg.Webhooks.AllowLoopbackDestinations ||
        Gateway.GatewayBindPolicy.IsLoopbackBindHost(cfg.Server.Host);

    private WebhookEgressDecision CheckAddresses(IReadOnlyList<IPAddress> addresses)
    {
        var loopback = false;
        foreach (var address in addresses)
        {
            // Decode first: an IPv6 wrapper carrying a metadata or private IPv4
            // must be classified as what it reaches, not as "some IPv6 address".
            var ip = EgressAddressPolicy.PolicyAddress(address);

            if (EgressAddressPolicy.IsMetadata(ip))
            {
                return Refuse(ReasonNotAllowed, loopback);
            }

            // Before the private check, not after: loopback is inside
            // 127.0.0.0/8 and ::1, both of which the blocked lists contain, and
            // it is the one classification the operator can permit.
            if (EgressAddressPolicy.IsLoopback(ip))
            {
                loopback = true;
                if (!AllowLoopbackDestinations)
                {
                    return Refuse(ReasonLoopback, loopback);
                }

                continue;
            }

            if (EgressAddressPolicy.IsBlockedPrivate(ip))
            {
                return Refuse(ReasonNotAllowed, loopback);
            }
        }

        return new WebhookEgressDecision(true, loopback, "", addresses);
    }

    private static WebhookEgressDecision Refuse(string reason, bool loopback = false) =>
        new(false, loopback, reason, []);
}
