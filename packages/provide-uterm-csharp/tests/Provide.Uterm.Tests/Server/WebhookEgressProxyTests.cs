//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections.Concurrent;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// How a webhook request leaves with <c>security.egress_proxy_url</c> and without
/// (conformance/EGRESS_GUARD.md §7), against testdata/security_connectors_golden.json,
/// a copy of the TypeScript corpus that gen_security_connectors_golden.py records
/// from Python.
/// </summary>
public sealed class WebhookEgressProxyTests
{
    private const string Credentials = "ops:hunter2"; // pragma: allowlist secret

    /// <summary>The head of a request, line by line.</summary>
    /// <exception cref="IOException">
    /// The peer hung up without a word, as one does that refuses the certificate: TLS 1.3
    /// has the server done with the handshake before the client has looked at it.
    /// </exception>
    private static async Task<List<string>> ReadHeadAsync(Stream stream)
    {
        var head = new StringBuilder();
        var one = new byte[1];
        while (!head.ToString().EndsWith("\r\n\r\n", StringComparison.Ordinal) && await stream.ReadAsync(one) == 1)
        {
            head.Append((char)one[0]);
        }

        return head.Length > 0 ? [.. head.ToString().Split("\r\n")] : throw new IOException("nothing was asked");
    }

    /// <summary>A peer that keeps what it is sent and answers 503.</summary>
    private sealed class Busy(ConcurrentQueue<string> received) : MemoryStream(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n"u8.ToArray())
    {
        public override ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken cancellationToken = default)
        {
            received.Enqueue(Encoding.ASCII.GetString(buffer.Span));
            return ValueTask.CompletedTask;
        }
    }

    private sealed class Answers(Func<string, IPAddress[]> lookup) : IHostResolver
    {
        public Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default) =>
            Task.FromResult<IReadOnlyList<IPAddress>>(lookup(host));
    }

    private static async Task WithResolverAsync(Func<string, IPAddress[]> lookup, Func<Task> body)
    {
        var saved = EgressGuard.ResolveHostAsync;
        EgressGuard.ResolveHostAsync = (host, _) => Task.FromResult(lookup(host));
        try
        {
            await body();
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }
    }

    [Fact]
    public async Task Every_recorded_request_takes_the_references_route()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var section = golden.RootElement.GetProperty("egress_proxy");
        var names = section.GetProperty("resolver").EnumerateObject().ToDictionary(
            p => p.Name, p => p.Value.EnumerateArray().Select(a => IPAddress.Parse(a.GetString()!)).ToArray());
        IPAddress[] Lookup(string host) => names.TryGetValue(host, out var found) ? found : throw new SocketException();
        var rows = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(162, rows.Count);
        await WithResolverAsync(Lookup, async () =>
        {
            foreach (var row in rows)
            {
                var name = $"{row.GetProperty("kind")} loopback={row.GetProperty("loopback_permitted")} "
                    + $"proxy={row.GetProperty("proxy")} {row.GetProperty("target")}";
                Assert.Equal((name, Expected(row)), (name, await RouteAsync(row, Lookup)));
            }
        });
    }

    private static string Expected(JsonElement row) => row.GetProperty("outcome").GetString() switch
    {
        "direct" => "direct " + string.Join(' ', row.GetProperty("addresses").EnumerateArray()),
        "proxy" when row.GetProperty("request").GetString() == "CONNECT" => $"CONNECT {row.GetProperty("authority")} HTTP/1.1",
        "proxy" => $"POST http://{row.GetProperty("authority")}/in HTTP/1.1",
        var refused => refused!,
    };

    private static async Task<string> RouteAsync(JsonElement row, Func<string, IPAddress[]> lookup)
    {
        var target = row.GetProperty("target").GetString()!;
        var proxy = row.GetProperty("proxy").GetString() is { } url ? EgressProxy.Parse(url) : null;
        var dials = new ConcurrentQueue<string>();
        var sent = new ConcurrentQueue<string>();
        using var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromSeconds(5), proxy, dial: (to, _) =>
        {
            dials.Enqueue(to.Address.ToString());
            return to.Port == 3128
                ? Task.FromResult<Stream>(new Busy(sent))
                : throw new SocketException((int)SocketError.ConnectionRefused);
        }));

        if (row.GetProperty("kind").GetString() == "operator")
        {
            using var webhook = new OperatorWebhook(target, httpClient: http, egressProxy: proxy);
            Assert.Null(await webhook.PostAsync("{}"u8.ToArray()));
        }
        else
        {
            var refused = false;
            await using var manager = new WebhookManager(
                row.GetProperty("loopback_permitted").GetBoolean(), new Answers(lookup), egressProxy: proxy);
            refused = Record.Exception(() => manager.ValidateUrl(target)) is ArgumentException;
            var (verdict, route) = await manager.ClassifyDeliveryAsync(new WebhookConfig { Url = target, SessionId = "s" });
            Assert.Equal(refused, verdict != DeliveryVerdict.Allowed);
            if (!refused)
            {
                using var request = new HttpRequestMessage(HttpMethod.Post, target);
                PinnedHttp.Pin(request, route);
                await Record.ExceptionAsync(() => http.SendAsync(request));
            }
        }

        if (dials.IsEmpty)
        {
            return "refused";
        }

        if (sent.TryPeek(out var first))
        {
            Assert.Equal("10.9.9.9", Assert.Single(dials));
            return first.Split("\r\n")[0];
        }

        return "direct " + string.Join(' ', dials);
    }

    /// <summary>A forward proxy, plain or over TLS, that leads every request to one destination.</summary>
    private sealed class Proxy : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly X509Certificate2? _certificate;
        private readonly int _destination;
        private readonly string _answer;

        public Proxy(int destination, X509Certificate2? certificate = null, string answer = "HTTP/1.1 200 OK\r\n\r\n")
        {
            (_destination, _certificate, _answer) = (destination, certificate, answer);
            _listener.Start();
            _ = ServeAsync();
        }

        public int Port => ((IPEndPoint)_listener.LocalEndpoint).Port;

        public ConcurrentQueue<List<string>> Requests { get; } = new();

        private async Task ServeAsync()
        {
            while (true)
            {
                using var client = await _listener.AcceptTcpClientAsync();
                try
                {
                    Stream stream = client.GetStream();
                    if (_certificate is not null)
                    {
                        var tls = new SslStream(stream);
                        await tls.AuthenticateAsServerAsync(_certificate);
                        stream = tls;
                    }

                    var head = await ReadHeadAsync(stream);
                    Requests.Enqueue(head);
                    if (!head[0].StartsWith("CONNECT ", StringComparison.Ordinal))
                    {
                        await stream.WriteAsync("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"u8.ToArray());
                        continue;
                    }

                    await stream.WriteAsync(Encoding.ASCII.GetBytes(_answer));
                    using var upstream = new TcpClient();
                    await upstream.ConnectAsync(IPAddress.Loopback, _destination);
                    _ = stream.CopyToAsync(upstream.GetStream());
                    await upstream.GetStream().CopyToAsync(stream);
                    client.Client.Shutdown(SocketShutdown.Send);
                }
                catch (Exception ex) when (ex is IOException or SocketException or System.Security.Authentication.AuthenticationException)
                {
                    // The client hung up: some rows want it to.
                }
            }
        }

        public void Dispose() => _listener.Dispose();
    }

    /// <summary>An https endpoint, and what it was asked.</summary>
    private sealed class Destination : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly X509Certificate2 _certificate;

        public Destination(X509Certificate2 certificate)
        {
            _certificate = certificate;
            _listener.Start();
            _ = ServeAsync();
        }

        public int Port => ((IPEndPoint)_listener.LocalEndpoint).Port;

        public ConcurrentQueue<List<string>> Requests { get; } = new();

        public string? ServerName { get; private set; }

        private async Task ServeAsync()
        {
            while (true)
            {
                using var client = await _listener.AcceptTcpClientAsync();
                try
                {
                    using var tls = new SslStream(client.GetStream());
                    await tls.AuthenticateAsServerAsync(
                        (_, hello, _, _) =>
                        {
                            ServerName = hello.ServerName;
                            return ValueTask.FromResult(new SslServerAuthenticationOptions { ServerCertificate = _certificate });
                        },
                        null);
                    Requests.Enqueue(await ReadHeadAsync(tls));
                    await tls.WriteAsync("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"u8.ToArray());
                }
                catch (Exception ex) when (ex is IOException or System.Security.Authentication.AuthenticationException)
                {
                    // A client that does not trust the certificate.
                }
            }
        }

        public void Dispose() => _listener.Dispose();
    }

    private static Task<HttpResponseMessage> SendAsync(string url, EgressProxy proxy, X509Certificate2 trusted)
    {
        var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromSeconds(10), proxy, trust: TestCertificates.Trusting(trusted)));
        var request = new HttpRequestMessage(HttpMethod.Post, url);
        PinnedHttp.Pin(request, new EgressRoute([IPAddress.Loopback], ViaProxy: true));
        return http.SendAsync(request);
    }

    [Theory]
    [InlineData("http")]
    [InlineData("https")]
    public async Task A_secure_target_is_tunnelled_to_and_never_sees_the_credentials(string scheme)
    {
        using var certificate = TestCertificates.For("hook.example", "proxy.example");
        using var destination = new Destination(certificate);
        using var server = new Proxy(destination.Port, scheme == "https" ? certificate : null);
        var proxy = EgressProxy.Parse($"{scheme}://{Credentials}@proxy.example:{server.Port}");

        using var response = await SendAsync("https://hook.example/in", proxy, certificate);

        Assert.Equal(HttpStatusCode.NoContent, response.StatusCode);
        Assert.Equal("hook.example", destination.ServerName);
        Assert.Equal(
            ["CONNECT hook.example:443 HTTP/1.1", "Host: hook.example:443", "Proxy-Authorization: Basic b3BzOmh1bnRlcjI=", "", ""], // pragma: allowlist secret
            Assert.Single(server.Requests));
        var request = Assert.Single(destination.Requests);
        Assert.Equal("POST /in HTTP/1.1", request[0]);
        Assert.DoesNotContain(request, line => line.StartsWith("Proxy-", StringComparison.OrdinalIgnoreCase));
    }

    [Theory]
    [InlineData("http")]
    [InlineData("https")]
    public async Task A_plain_target_is_requested_from_the_proxy(string scheme)
    {
        using var certificate = TestCertificates.For("proxy.example");
        using var server = new Proxy(0, scheme == "https" ? certificate : null);
        var proxy = EgressProxy.Parse($"{scheme}://{Credentials}@proxy.example:{server.Port}");

        using var response = await SendAsync("http://hook.example:8080/in", proxy, certificate);

        Assert.Equal(HttpStatusCode.NoContent, response.StatusCode);
        var request = Assert.Single(server.Requests);
        Assert.Equal("POST http://hook.example:8080/in HTTP/1.1", request[0]);
        Assert.Contains("Host: hook.example:8080", request);
        Assert.Contains("Proxy-Authorization: Basic b3BzOmh1bnRlcjI=", request); // pragma: allowlist secret
    }

    [Fact]
    public async Task The_targets_certificate_must_name_the_target_and_the_proxys_the_proxy()
    {
        using var certificate = TestCertificates.For("hook.example");
        using var destination = new Destination(certificate);
        using var plain = new Proxy(destination.Port);
        await Assert.ThrowsAsync<HttpRequestException>(() => SendAsync(
            "https://other.example/in", EgressProxy.Parse($"http://proxy.example:{plain.Port}"), certificate));
        Assert.Empty(destination.Requests);

        using var secure = new Proxy(destination.Port, certificate);
        await Assert.ThrowsAnyAsync<Exception>(() => SendAsync(
            "https://hook.example/in", EgressProxy.Parse($"https://proxy.example:{secure.Port}"), certificate));
        Assert.Empty(secure.Requests);
    }

    [Theory]
    [InlineData("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")]
    [InlineData("SSH-2.0-OpenSSH 200 OK\r\n\r\n")]
    [InlineData("nonsense\r\n\r\n")]
    [InlineData(null)]
    public async Task A_proxy_that_does_not_connect_is_a_failed_request(string? answer)
    {
        using var certificate = TestCertificates.For("hook.example");
        using var destination = new Destination(certificate);
        using var server = new Proxy(destination.Port, answer: answer ?? "HTTP/1.1 200 OK\r\nX-Long: " + new string('x', 20_000));

        await Assert.ThrowsAsync<HttpRequestException>(() => SendAsync(
            "https://hook.example/in", EgressProxy.Parse($"http://proxy.example:{server.Port}"), certificate));
        Assert.Empty(destination.Requests);
    }

    [Fact]
    public async Task A_proxy_that_is_down_is_not_gone_around_and_its_credentials_are_not_logged()
    {
        using var down = new TcpListener(IPAddress.Loopback, 0);
        down.Start();
        var port = ((IPEndPoint)down.LocalEndpoint).Port;
        down.Stop();
        using var target = new WebhookOperatorPinnedTests.Endpoint();
        var proxy = EgressProxy.Parse($"http://{Credentials}@127.0.0.1:{port}");

        // The one address the target has is this machine's, and the target is up.
        await WithResolverAsync(_ => [IPAddress.Loopback], async () =>
        {
            using var webhook = new OperatorWebhook($"http://policy.example:{target.Port}/", egressProxy: proxy);
            Assert.Null(await webhook.PostAsync("{}"u8.ToArray()));

            var bus = new EventBus();
            var log = new ConcurrentQueue<string>();
            var gaveUp = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            await using var manager = new WebhookManager(
                onMetric: (metric, _) =>
                {
                    if (metric == WebhookManager.DeliveryGivingUpMetric)
                    {
                        gaveUp.TrySetResult();
                    }
                },
                delivery: new WebhookDeliveryOptions { EventBus = bus, RetryDelays = [], OnLog = (_, line) => log.Enqueue(line) },
                egressProxy: proxy);
            manager.Register("s", $"http://hook.example:{target.Port}/", null, null, null);
            bus.Enqueue("s", new Dictionary<string, object?> { ["type"] = "snapshot" });
            await gaveUp.Task.WaitAsync(TimeSpan.FromSeconds(10));
            Assert.NotEmpty(log);
            Assert.DoesNotContain(log, line => line.Contains("hunter2", StringComparison.Ordinal));
        });
        Assert.Equal(0, target.Connections);
    }

    [Theory]
    [InlineData("http://169.254.169.254/latest", "169.254.169.254")]
    [InlineData("http://2852039166/latest", "169.254.169.254")]
    public async Task A_target_that_no_proxy_may_be_asked_for_is_named(string url, string host)
    {
        var refused = await Assert.ThrowsAsync<InvalidOperationException>(
            () => EgressGuard.AssertWebhookTargetAllowedAsync(url, EgressProxy.Parse("http://proxy.example:3128")));
        Assert.Equal($"webhook host '{host}' is not allowed", refused.Message);
    }

    [Theory]
    [InlineData("169.254.169.254")]
    [InlineData("10.0.0.1 169.254.169.254")]
    [InlineData(null)]
    public async Task A_proxy_whose_name_has_no_address_to_use_is_not_dialled(string? address)
    {
        await WithResolverAsync(
            _ => address is null ? throw new SocketException() : [.. address.Split(' ').Select(IPAddress.Parse)],
            async () =>
            {
                var route = await EgressGuard.AssertWebhookTargetAllowedAsync(
                    "https://policy.example/", EgressProxy.Parse("http://proxy.example:3128"));
                Assert.True(route.ViaProxy);
                Assert.Empty(route.Addresses);
            });
    }

    [Fact]
    public async Task A_loopback_target_of_a_shared_session_is_refused_at_delivery()
    {
        var metrics = new List<string>();
        var shared = false;
        await using var manager = new WebhookManager(
            allowLoopbackDestinations: true,
            tunnelShareActive: _ => shared,
            onMetric: (metric, _) => metrics.Add(metric),
            egressProxy: EgressProxy.Parse("http://127.0.0.1:3128"));
        var loopback = new WebhookConfig { Url = "http://127.0.0.1:9000/in", SessionId = "s" };
        var (allowed, route) = await manager.ClassifyDeliveryAsync(loopback);
        Assert.Equal((DeliveryVerdict.Allowed, false), (allowed, route.ViaProxy));

        shared = true;
        Assert.Equal(DeliveryVerdict.RefusedTunnelShare, (await manager.ClassifyDeliveryAsync(loopback)).Verdict);
        Assert.Equal([WebhookManager.DeliveryBlockedTunnelMetric], metrics);

        // A name goes to the proxy, whatever it may resolve to there.
        Assert.True(manager.IsDeliveryAllowed(new WebhookConfig { Url = "http://hook.example/in", SessionId = "s" }));
    }

    [Fact]
    public async Task A_configured_server_sends_its_webhooks_through_the_proxy_and_not_the_environments()
    {
        using var proxy = new Proxy(0);
        using var ambient = new WebhookOperatorPinnedTests.Endpoint();
        var savedProxy = HttpClient.DefaultProxy;
        HttpClient.DefaultProxy = new WebProxy("127.0.0.1", ambient.Port);
        try
        {
            var cfg = UtermServerConfig.Default();
            cfg.Security.EgressProxyUrl = EgressProxy.Parse($"http://127.0.0.1:{proxy.Port}");
            cfg.Governance.AuthzWebhookUrl = "http://policy.example/authz";
            Assert.False(AuthorizationService.FromConfig(cfg).HasCapability(new Principal { SubjectId = "alice" }, "session.read"));
            Assert.Equal("POST http://policy.example/authz HTTP/1.1", Assert.Single(proxy.Requests)[0]);

            var (server, _) = ServerFactory.CreateFromConfig(cfg);
            var manager = server.WebhooksForTests;
            manager.Register("s", "http://hook.example/in", null, null, null);
            server.HubForTests.EventBus.Enqueue("s", new Dictionary<string, object?> { ["type"] = "snapshot" });
            for (var i = 0; proxy.Requests.Count < 2 && i < 500; i++)
            {
                await Task.Delay(20);
            }

            await manager.DisposeAsync();
            Assert.Equal("POST http://hook.example/in HTTP/1.1", proxy.Requests.Last()[0]);
            Assert.Equal(0, ambient.Connections);
        }
        finally
        {
            HttpClient.DefaultProxy = savedProxy;
        }
    }
}
