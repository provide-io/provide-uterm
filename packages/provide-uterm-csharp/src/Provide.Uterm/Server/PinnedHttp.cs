//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Headers;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using Provide.Uterm.ServerConfig;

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
    private static readonly HttpRequestOptionsKey<EgressRoute> Route = new("uterm.egress-route");

    /// <summary>The most an answer to CONNECT may hold.</summary>
    private const int MaxConnectAnswer = 16 * 1024;

    /// <summary>The most an answer may hold, as in Python (<c>_http.MAX_ANSWER_BYTES</c>).</summary>
    private const int MaxAnswerBytes = 1 << 20;

    /// <summary>What <see cref="SendCheckedAsync"/> got back.</summary>
    internal sealed record Answer(int Status, HttpResponseHeaders Headers, byte[] Body);

    /// <summary>
    /// Send one request to a URL the operator configured, and read a small answer. It goes
    /// to the addresses the egress guard checked, or through the operator's proxy; a
    /// redirect is an answer, not an instruction. <paramref name="timeout"/> covers all of
    /// it, from the name lookup to the last byte.
    /// </summary>
    /// <param name="http">A client of a handler <see cref="CreateHandler"/> made.</param>
    /// <exception cref="TimeoutException">It took longer.</exception>
    /// <exception cref="HttpRequestException">It failed, or the answer is longer than may be.</exception>
    public static Task<Answer> SendCheckedAsync(
        HttpClient http, HttpRequestMessage request, EgressProxy? proxy, TimeSpan timeout, CancellationToken cancellationToken = default) =>
        HardTimeout.RunAsync(
            async expired =>
            {
                Pin(request, await EgressGuard.AssertWebhookTargetAllowedAsync(request.RequestUri!.OriginalString, proxy).ConfigureAwait(false));
                using var response = await http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, expired).ConfigureAwait(false);
                await response.Content.LoadIntoBufferAsync(MaxAnswerBytes, expired).ConfigureAwait(false);
                var body = await response.Content.ReadAsByteArrayAsync(expired).ConfigureAwait(false);
                return new Answer((int)response.StatusCode, response.Headers, body);
            },
            timeout,
            cancellationToken);

    /// <summary>Name the only way <paramref name="request"/> may leave.</summary>
    public static void Pin(HttpRequestMessage request, EgressRoute route) => request.Options.Set(Route, route);

    /// <summary>A handler that sends each request along the route it was pinned to.</summary>
    /// <param name="connectTimeout">Shared among a request's addresses, so a silent one leaves time for the next.</param>
    /// <param name="proxy">Where a request goes whose route leads through the proxy.</param>
    /// <param name="dial">How one address is connected to.</param>
    /// <param name="trust">Which certificates to accept, of targets and of the proxy; null for the system's.</param>
    public static HttpMessageHandler CreateHandler(
        TimeSpan connectTimeout,
        EgressProxy? proxy = null,
        Func<IPEndPoint, CancellationToken, Task<Stream>>? dial = null,
        X509ChainPolicy? trust = null)
    {
        var connector = new Connector(connectTimeout, proxy, dial ?? DialAsync, trust);
        return new RoutedHandler(
            new HttpMessageInvoker(NewHandler(connector.ConnectAsync, trust)),
            proxy is null ? null : new HttpMessageInvoker(NewHandler(connector.ConnectToProxyAsync, trust, new WebProxy(proxy.Url))),
            proxy?.Authorization);
    }

    private static SocketsHttpHandler NewHandler(
        Func<SocketsHttpConnectionContext, CancellationToken, ValueTask<Stream>> connect,
        X509ChainPolicy? trust,
        WebProxy? proxy = null) => new()
    {
        // The environment's proxy would resolve the name itself, and a redirect names a host nobody checked.
        UseProxy = proxy is not null,
        Proxy = proxy,
        AllowAutoRedirect = false,
        // Never reuse a connection: it was made to an address checked for an earlier request.
        PooledConnectionLifetime = TimeSpan.Zero,
        ConnectCallback = connect,
        SslOptions = new SslClientAuthenticationOptions { CertificateChainPolicy = trust },
    };

    /// <summary>
    /// Picks the connection for a request. An <c>http</c> target is requested from
    /// the proxy in absolute form; an <c>https</c> one is tunnelled to, so TLS is
    /// verified end to end against the target's name.
    /// </summary>
    private sealed class RoutedHandler(HttpMessageInvoker direct, HttpMessageInvoker? viaProxy, string? authorization)
        : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            if (RouteOf(request) is not { ViaProxy: true } || request.RequestUri!.Scheme != Uri.UriSchemeHttp)
            {
                return direct.SendAsync(request, cancellationToken);
            }

            if (authorization is not null)
            {
                request.Headers.TryAddWithoutValidation("Proxy-Authorization", authorization);
            }

            return viaProxy!.SendAsync(request, cancellationToken);
        }

        protected override void Dispose(bool disposing)
        {
            direct.Dispose();
            viaProxy?.Dispose();
            base.Dispose(disposing);
        }
    }

    private static EgressRoute? RouteOf(HttpRequestMessage request) =>
        request.Options.TryGetValue(Route, out var route) ? route : null;

    private sealed class Connector(
        TimeSpan connectTimeout,
        EgressProxy? proxy,
        Func<IPEndPoint, CancellationToken, Task<Stream>> dial,
        X509ChainPolicy? trust)
    {
        public async ValueTask<Stream> ConnectAsync(SocketsHttpConnectionContext context, CancellationToken ct)
        {
            if (RouteOf(context.InitialRequestMessage) is not { ViaProxy: true })
            {
                return await ConnectToProxyAsync(context, ct).ConfigureAwait(false);
            }

            using var budget = CancellationTokenSource.CreateLinkedTokenSource(ct);
            budget.CancelAfter(connectTimeout);
            var stream = await DialFirstAsync(context.InitialRequestMessage, proxy!.Url.Port, budget.Token).ConfigureAwait(false);
            try
            {
                if (proxy.Url.Scheme == Uri.UriSchemeHttps)
                {
                    stream = await SecureAsync(stream, proxy.Url.IdnHost, budget.Token).ConfigureAwait(false);
                }

                var target = context.InitialRequestMessage.RequestUri!;
                await TunnelAsync(stream, $"{target.Host}:{target.Port}", budget.Token).ConfigureAwait(false);

                // Here and not left to the handler: given a stream that is encrypted
                // already, as one to an https proxy is, it would add nothing to it.
                return await SecureAsync(stream, target.IdnHost, budget.Token).ConfigureAwait(false);
            }
            catch
            {
                await stream.DisposeAsync().ConfigureAwait(false);
                throw;
            }
        }

        private async Task<Stream> SecureAsync(Stream inner, string host, CancellationToken ct)
        {
            var tls = new SslStream(inner);
            await tls.AuthenticateAsClientAsync(
                new SslClientAuthenticationOptions { TargetHost = host, CertificateChainPolicy = trust }, ct)
                .ConfigureAwait(false);
            return tls;
        }

        /// <summary>Dial the port the handler asks for: the target's own, or its proxy's.</summary>
        public ValueTask<Stream> ConnectToProxyAsync(SocketsHttpConnectionContext context, CancellationToken ct) =>
            new(DialFirstAsync(context.InitialRequestMessage, context.DnsEndPoint.Port, ct));

        private async Task<Stream> DialFirstAsync(HttpRequestMessage request, int port, CancellationToken ct)
        {
            var addresses = RouteOf(request)?.Addresses ?? [];
            Exception refused = new HttpRequestException("no address to dial");
            foreach (var address in addresses)
            {
                using var budget = CancellationTokenSource.CreateLinkedTokenSource(ct);
                budget.CancelAfter(connectTimeout / addresses.Count);
                try
                {
                    return await dial(new IPEndPoint(address, port), budget.Token).ConfigureAwait(false);
                }
                catch (Exception ex) when (!ct.IsCancellationRequested)
                {
                    refused = ex;
                }
            }

            throw refused;
        }

        /// <summary>Have the proxy connect <paramref name="stream"/> to <paramref name="authority"/>.</summary>
        private async Task TunnelAsync(Stream stream, string authority, CancellationToken ct)
        {
            var credentials = proxy!.Authorization is null ? "" : $"Proxy-Authorization: {proxy.Authorization}\r\n";
            await stream.WriteAsync(
                Encoding.ASCII.GetBytes($"CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n{credentials}\r\n"), ct)
                .ConfigureAwait(false);

            // Byte by byte: whatever follows the head belongs to the target.
            var head = new StringBuilder();
            var one = new byte[1];
            while (head.Length < MaxConnectAnswer && !head.ToString(Math.Max(0, head.Length - 4), Math.Min(4, head.Length)).Equals("\r\n\r\n", StringComparison.Ordinal))
            {
                await stream.ReadExactlyAsync(one, ct).ConfigureAwait(false);
                head.Append((char)one[0]);
            }

            var status = head.ToString().Split(' ', 3);
            if (status.Length < 3 || !status[0].StartsWith("HTTP/1.", StringComparison.Ordinal) || !status[1].StartsWith('2'))
            {
                throw new HttpRequestException("the egress proxy refused the connection");
            }
        }
    }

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
