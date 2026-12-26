//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Shell;

namespace Provide.Uterm.Server;

/// <summary>
/// <c>security.ushell_block_private_addresses</c>: where the commands of <c>ushell</c> may go.
/// </summary>
/// <remarks>
/// The shell makes its requests itself, with the server's own reach. With the setting on,
/// each one, that of a redirect too, passes the guard of the webhooks
/// (<c>conformance/EGRESS_GUARD.md</c> §8): it goes to the addresses that were checked, or
/// through <c>security.egress_proxy_url</c>. Python's <c>server/ushell_web.py</c>.
/// </remarks>
internal sealed class UshellWebGuard(EgressProxy? proxy, IHostResolver? resolver, HttpMessageHandler sender)
    : DelegatingHandler(sender)
{
    internal const string Refusal =
        "the address is internal or cannot be found (security.ushell_block_private_addresses)";

    private readonly WebhookEgressPolicy _policy =
        new(allowLoopbackDestinations: false, resolver, viaProxy: proxy is not null);

    /// <summary>What makes the requests of <c>ushell</c>; null when the shell goes wherever it is told.</summary>
    /// <param name="dial">How one address is connected to.</param>
    public static HttpClient? ClientFor(
        SecurityConfig security, IHostResolver? resolver = null, Func<IPEndPoint, CancellationToken, Task<Stream>>? dial = null)
    {
        if (!security.UshellBlockPrivateAddresses) return null;
        var proxy = security.EgressProxyUrl;
        var sender = PinnedHttp.CreateHandler(ShellHttp.FetchTimeout, proxy, dial);
        // The shell sets the time limit of a request, redirects and all.
        return new HttpClient(new UshellWebGuard(proxy, resolver, sender)) { Timeout = Timeout.InfiniteTimeSpan };
    }

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
    {
        var decision = await _policy
            .ClassifyAsync(request.RequestUri!.OriginalString, WebhookEgressPolicy.DeliveryResolveTimeout).ConfigureAwait(false);
        if (!decision.Allowed) throw new ShellRequestException(Refusal);
        PinnedHttp.Pin(request, decision.ViaProxy
            ? await EgressGuard.RouteToProxyAsync(proxy!).ConfigureAwait(false)
            : new EgressRoute(decision.Addresses));
        return await base.SendAsync(request, cancellationToken).ConfigureAwait(false);
    }
}
