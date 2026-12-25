//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;

namespace Provide.Uterm.Server;

/// <summary>
/// HTTP to addresses that were checked beforehand, whatever the URL's host name
/// resolves to by the time of the connection (<c>conformance/EGRESS_GUARD.md</c> §5).
/// </summary>
/// <remarks>
/// Only the socket goes to the address. The <c>Host</c> header, the TLS server
/// name and the certificate check stay those of the URL.
/// </remarks>
internal static class PinnedHttp
{
    private static readonly HttpRequestOptionsKey<IReadOnlyList<IPAddress>> Addresses = new("uterm.pinned-addresses");

    /// <summary>Name the only addresses <paramref name="request"/> may be sent to, in the order to try them.</summary>
    public static void Pin(HttpRequestMessage request, IReadOnlyList<IPAddress> addresses) =>
        request.Options.Set(Addresses, addresses);

    /// <summary>A handler that sends each request to the addresses it was pinned to.</summary>
    /// <param name="connectTimeout">Shared among a request's addresses, so a silent one leaves time for the next.</param>
    /// <param name="dial">How one address is connected to.</param>
    public static SocketsHttpHandler CreateHandler(
        TimeSpan connectTimeout,
        Func<IPEndPoint, CancellationToken, Task<Stream>>? dial = null) => new()
    {
        // A proxy would resolve the name itself, and a redirect names a host nobody checked.
        UseProxy = false,
        AllowAutoRedirect = false,
        // Never reuse a connection: it was made to an address checked for an earlier request.
        PooledConnectionLifetime = TimeSpan.Zero,
        ConnectCallback = async (context, ct) =>
        {
            context.InitialRequestMessage.Options.TryGetValue(Addresses, out var addresses);
            Exception refused = new HttpRequestException("no address to dial");
            foreach (var address in addresses ?? [])
            {
                using var budget = CancellationTokenSource.CreateLinkedTokenSource(ct);
                budget.CancelAfter(connectTimeout / addresses!.Count);
                try
                {
                    return await (dial ?? DialAsync)(new IPEndPoint(address, context.DnsEndPoint.Port), budget.Token)
                        .ConfigureAwait(false);
                }
                catch (Exception ex) when (!ct.IsCancellationRequested)
                {
                    refused = ex;
                }
            }

            throw refused;
        },
    };

    private static async Task<Stream> DialAsync(IPEndPoint endpoint, CancellationToken ct)
    {
        var socket = new Socket(endpoint.AddressFamily, SocketType.Stream, ProtocolType.Tcp) { NoDelay = true };
        try
        {
            await socket.ConnectAsync(endpoint, ct).ConfigureAwait(false);
            return new NetworkStream(socket, ownsSocket: true);
        }
        catch
        {
            socket.Dispose();
            throw;
        }
    }
}
