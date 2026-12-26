//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System;
using System.Net;
using System.Threading;
using System.Threading.Tasks;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Server;

/// <summary>
/// SSRF egress guard for connector / graphical RFB dials. Parity with the
/// reference's <c>assert_connector_target_allowed</c>: cloud metadata is always
/// refused; private, loopback, link-local, multicast, unspecified and
/// IANA-reserved space is refused only when <c>blockPrivate</c> is set.
/// </summary>
/// <remarks>
/// <para>
/// Classification is delegated to <see cref="EgressAddressPolicy"/> — the same
/// classifier the webhook guard uses. It used to carry its own hand-rolled range
/// list, and two classifiers answering the same question is a drift generator:
/// the copy here was the permissive one, and it was permissive in ways that
/// mattered. It held only the two IPv4 metadata addresses, so
/// <c>fd00:ec2::254</c> (EC2 IPv6 metadata) was reachable; it did not decode the
/// IPv4-carrying IPv6 forms, so <c>64:ff9b::169.254.169.254</c> — which reaches
/// the v4 metadata service on a NAT64 cluster — read as "some IPv6 address"; and
/// its IPv6 arm knew nothing of the reserved blocks or the documentation ranges
/// that CPython's <c>is_private</c> / <c>is_reserved</c> cover.
/// </para>
/// <para>
/// The <c>blockPrivate</c> distinction is preserved exactly, because it is the
/// whole point of the flag: the reference's <c>_check_resolved_ip</c>
/// (<c>.../server/egress.py</c>) applies that entire set <em>only</em> when
/// <c>block_private</c> is true, and refuses metadata before consulting it. With
/// the flag off, connectors may reach internal hosts — which is what connectors
/// are for — so the guard must stay permissive there rather than inheriting the
/// webhook path's posture.
/// </para>
/// </remarks>
public static class EgressGuard
{
    /// <summary>
    /// Name resolution, a test seam defaulting to <see cref="Dns.GetHostAddressesAsync(string, CancellationToken)"/>,
    /// so the empty-answer refusal can be exercised without a resolver that
    /// actually answers with no addresses.
    /// </summary>
    internal static Func<string, CancellationToken, Task<IPAddress[]>> ResolveHostAsync { get; set; } =
        Dns.GetHostAddressesAsync;

    /// <summary>How long a name may take to resolve: the reference's <c>_EGRESS_RESOLVE_TIMEOUT_S</c>.</summary>
    internal static readonly TimeSpan DefaultResolveTimeout = TimeSpan.FromSeconds(5);

    /// <summary>The bound in force; a test seam, like <see cref="ResolveHostAsync"/>.</summary>
    internal static TimeSpan ResolveTimeout { get; set; } = DefaultResolveTimeout;

    private static Task<IPAddress[]> ResolveAsync(string host, CancellationToken cancellationToken = default) =>
        HardTimeout.RunAsync(ct => ResolveHostAsync(host, ct), ResolveTimeout, cancellationToken);

    /// <summary>
    /// Refuse a connector host that is, or resolves to, a blocked address.
    /// Returns the addresses that were checked: a caller that dials those rather
    /// than <paramref name="host"/> cannot be sent anywhere else by a second DNS
    /// answer.
    /// </summary>
    public static async Task<IPAddress[]> AssertConnectorTargetAllowedAsync(
        string host,
        bool blockPrivate = true,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(host))
        {
            throw new InvalidOperationException("empty connector host");
        }

        host = host.Trim().Trim('[', ']');
        if (IPAddress.TryParse(host, out var literal))
        {
            CheckIp(literal, $"connector target '{host}' resolves to", blockPrivate);
            return [literal];
        }

        IPAddress[] addrs;
        try
        {
            addrs = await ResolveAsync(host, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            throw new InvalidOperationException($"could not resolve connector host '{host}'", ex);
        }

        if (addrs.Length == 0)
        {
            throw new InvalidOperationException($"could not resolve connector host '{host}'");
        }

        foreach (var ip in addrs)
        {
            CheckIp(ip, $"connector target '{host}' resolves to", blockPrivate);
        }

        return addrs;
    }

    /// <summary>
    /// Refuse the address that a connector reached. It dials only what was judged before, so
    /// this finds something only where that was gone around.
    /// </summary>
    internal static void AssertPeerAllowed(IPAddress peer, bool blockPrivate) =>
        CheckIp(peer, $"connector peer '{peer}' is", blockPrivate);

    /// <summary>
    /// Refuse a webhook the operator configured (a policy engine) unless its URL
    /// names a host that is safe to reach. Cloud metadata never is; an internal
    /// host may be, since a policy engine is often one. Returns the only route the
    /// request may take, through <paramref name="proxy"/> if there is one.
    /// </summary>
    internal static async Task<EgressRoute> AssertWebhookTargetAllowedAsync(string url, EgressProxy? proxy = null)
    {
        var host = Uri.TryCreate(url, UriKind.Absolute, out var uri) ? uri.DnsSafeHost : "";
        if (host.Length == 0)
        {
            throw new InvalidOperationException($"webhook target '{ConnectorSecrets.DisplayUrl(url)}' has no host");
        }

        if (proxy is not null)
        {
            var written = WrittenHost.Addresses(WrittenHost.Of(url));
            return written is null || written.Any(IsMetadata)
                ? throw new InvalidOperationException($"webhook host '{host}' is not allowed")
                : written.Any(IsThisMachine)
                    ? new EgressRoute(written)
                    : await RouteToProxyAsync(proxy).ConfigureAwait(false);
        }

        IPAddress[] addresses;
        try
        {
            addresses = IPAddress.TryParse(host, out var literal)
                ? [literal]
                : await ResolveAsync(host).ConfigureAwait(false);
        }
        catch (Exception)
        {
            addresses = [];
        }

        if (addresses.Length == 0)
        {
            throw new InvalidOperationException($"webhook target '{ConnectorSecrets.DisplayUrl(url)}' could not be resolved");
        }

        if (addresses.Any(IsMetadata))
        {
            throw new InvalidOperationException($"webhook target '{ConnectorSecrets.DisplayUrl(url)}' resolves to a blocked metadata address");
        }

        return new EgressRoute(addresses);
    }

    /// <summary>
    /// The route through <paramref name="proxy"/>. Without an address to use it leads
    /// nowhere: that is an unreachable proxy, not a refused target, so it is left to
    /// the connection to fail.
    /// </summary>
    internal static async Task<EgressRoute> RouteToProxyAsync(EgressProxy proxy)
    {
        IPAddress[] addresses;
        try
        {
            addresses = IPAddress.TryParse(proxy.Url.DnsSafeHost, out var literal)
                ? [literal]
                : await ResolveAsync(proxy.Url.DnsSafeHost).ConfigureAwait(false);
        }
        catch (Exception)
        {
            addresses = [];
        }

        return new EgressRoute(addresses.Any(IsMetadata) ? [] : addresses, ViaProxy: true);
    }

    private static bool IsMetadata(IPAddress address) =>
        EgressAddressPolicy.IsMetadata(EgressAddressPolicy.PolicyAddress(address));

    /// <summary>
    /// Whether <paramref name="address"/> means this machine, which it would not to
    /// a proxy. Connecting to the unspecified address reaches loopback.
    /// </summary>
    private static bool IsThisMachine(IPAddress address)
    {
        var ip = EgressAddressPolicy.PolicyAddress(address);
        return EgressAddressPolicy.IsLoopback(ip) || ip.Equals(IPAddress.Any) || ip.Equals(IPAddress.IPv6Any);
    }

    private static void CheckIp(IPAddress ip, string what, bool blockPrivate)
    {
        // Decode first, classify second: an IPv6 wrapper carrying a metadata or
        // private IPv4 has to be judged on what it actually reaches, not on the
        // family of the literal it was written as.
        var target = EgressAddressPolicy.PolicyAddress(ip);

        if (EgressAddressPolicy.IsMetadata(target))
        {
            throw new EgressBlockedException($"{what} a blocked metadata address");
        }

        if (!blockPrivate)
        {
            return;
        }

        // Loopback is asked separately because EgressAddressPolicy keeps it
        // separate — the webhook guard has an operator-facing key that turns it
        // alone back on (EGRESS_GUARD.md §2). The connector guard has no such
        // key: under blockPrivate the whole set goes, loopback with it, matching
        // the reference's single `ip.is_private or ip.is_loopback or …` test.
        if (EgressAddressPolicy.IsLoopback(target)
            || EgressAddressPolicy.IsBlockedPrivate(target))
        {
            throw new EgressBlockedException($"{what} a blocked internal address");
        }
    }

    // RFC 6598 CGNAT used to be refused here and here only, because at the time
    // this guard was consolidated no other port blocked it and adding it to the
    // shared list would have made *this* port's webhook guard the odd one out.
    // Every port blocks it now (EGRESS_GUARD.md §1 pins it), so it moved into
    // EgressAddressPolicy.BlockedPrivateV4 and this guard inherits it — which is
    // what makes the webhook path refuse it too. Keeping a private copy here
    // would have left the two paths disagreeing again, one range at a time.
}

/// <summary>A target that a session may not go to, however often it asks.</summary>
internal sealed class EgressBlockedException(string message) : InvalidOperationException(message);
