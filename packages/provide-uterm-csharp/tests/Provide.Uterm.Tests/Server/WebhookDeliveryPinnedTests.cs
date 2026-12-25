//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// Where a webhook is dialled, against the webhook_delivery section of
/// testdata/security_connectors_golden.json, a copy of the TypeScript corpus that
/// gen_security_connectors_golden.py records from Python.
/// </summary>
public sealed class WebhookDeliveryPinnedTests
{
    /// <summary>
    /// A public address when the webhook is registered, then the one answer its
    /// delivery may use, and the metadata service from there on. Null never answers.
    /// </summary>
    private sealed class Rebinding(IReadOnlyList<IPAddress>? atDelivery) : IHostResolver
    {
        private int _asked;

        public Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default) =>
            _asked++ switch
            {
                0 => Task.FromResult<IReadOnlyList<IPAddress>>([IPAddress.Parse("93.184.216.34")]),
                1 => atDelivery is null
                    ? new TaskCompletionSource<IReadOnlyList<IPAddress>>().Task
                    : Task.FromResult(atDelivery),
                _ => Task.FromResult<IReadOnlyList<IPAddress>>([IPAddress.Parse("169.254.169.254")]),
            };
    }

    private static X509Certificate2 Certificate()
    {
        using var key = RSA.Create(2048);
        var request = new CertificateRequest("CN=webhook test", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        var names = new SubjectAlternativeNameBuilder();
        names.AddDnsName("hook.example");
        names.AddIpAddress(IPAddress.Parse("93.184.216.34"));
        request.CertificateExtensions.Add(names.Build());
        using var signed = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddDays(1));
        return X509CertificateLoader.LoadPkcs12(signed.Export(X509ContentType.Pkcs12), null);
    }

    /// <summary>Read one request, answer it, and report the Host header and TLS server name it carried.</summary>
    private static async Task<(string Host, string? ServerName)> AnswerAsync(
        TcpListener listener, X509Certificate2? certificate, string answer)
    {
        using var client = await listener.AcceptTcpClientAsync();
        Stream stream = client.GetStream();
        string? serverName = null;
        if (certificate is not null)
        {
            var tls = new SslStream(stream);
            await tls.AuthenticateAsServerAsync(
                (_, hello, _, _) =>
                {
                    serverName = hello.ServerName;
                    return ValueTask.FromResult(new SslServerAuthenticationOptions { ServerCertificate = certificate });
                },
                null);
            stream = tls;
        }

        var head = new StringBuilder();
        var one = new byte[1];
        while (!head.ToString().EndsWith("\r\n\r\n", StringComparison.Ordinal) && await stream.ReadAsync(one) == 1)
        {
            head.Append((char)one[0]);
        }

        await stream.WriteAsync(Encoding.ASCII.GetBytes($"HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        var host = head.ToString().Split("\r\n").Single(l => l.StartsWith("Host: ", StringComparison.Ordinal))[6..];
        return (host, serverName);
    }

    [Fact]
    public async Task A_delivery_dials_only_the_addresses_that_were_checked()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var rows = golden.RootElement.GetProperty("webhook_delivery").EnumerateArray().ToList();
        Assert.Equal(10, rows.Count);
        using var certificate = Certificate();
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var url = row.GetProperty("url").GetString()!;
            var secure = url.StartsWith("https:", StringComparison.Ordinal);
            var unreachable = row.GetProperty("unreachable").EnumerateArray().Select(a => a.GetString()).ToList();
            var expected = row.GetProperty("dials").EnumerateArray().ToList();

            using var receiver = new TcpListener(IPAddress.Loopback, 0);
            receiver.Start();
            var dials = new List<(string, int)>();
            using var handler = PinnedHttp.CreateHandler(TimeSpan.FromSeconds(10), async (to, ct) =>
            {
                dials.Add((to.Address.ToString(), to.Port));
                if (unreachable.Contains(to.Address.ToString()))
                {
                    throw new SocketException((int)SocketError.HostUnreachable);
                }

                var tcp = new TcpClient();
                await tcp.ConnectAsync((IPEndPoint)receiver.LocalEndpoint, ct);
                return tcp.GetStream();
            });
            handler.SslOptions.CertificateChainPolicy = new X509ChainPolicy
            {
                TrustMode = X509ChainTrustMode.CustomRootTrust,
                CustomTrustStore = { certificate },
                RevocationMode = X509RevocationMode.NoCheck,
            };

            var resolved = row.GetProperty("resolved");
            var resolver = new Rebinding(resolved.ValueKind == JsonValueKind.Null
                ? null
                : resolved.EnumerateArray().Select(a => IPAddress.Parse(a.GetString()!)).ToList());
            var bus = new EventBus();
            var refused = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
            await using var manager = new WebhookManager(
                allowLoopbackDestinations: false,
                resolver: resolver,
                onMetric: (metric, _) => refused.TrySetResult(metric),
                delivery: new WebhookDeliveryOptions { EventBus = bus, Transport = handler, RetryDelays = [], ResolveTimeout = TimeSpan.FromMilliseconds(50) });
            manager.Register("s", url, null, null, null);
            var answered = expected.Count == 0 ? null : AnswerAsync(receiver, secure ? certificate : null, "204 No Content");
            bus.Enqueue("s", new Dictionary<string, object?> { ["type"] = "snapshot" });
            if (answered is null)
            {
                Assert.Equal(WebhookManager.DeliveryBlockedMetric, await refused.Task.WaitAsync(TimeSpan.FromSeconds(10)));
            }
            else
            {
                var (host, serverName) = await answered.WaitAsync(TimeSpan.FromSeconds(10));
                var last = expected[^1];
                Assert.Equal((name, last.GetProperty("host_header").GetString()), (name, host));

                // TLS never sends a literal as a server name; the certificate is checked against it all the same.
                var named = last.GetProperty("server_name").GetString();
                Assert.Equal((name, IPAddress.TryParse(named, out _) ? "" : named), (name, serverName));
            }

            Assert.Equal(
                (name, string.Join(' ', expected.Select(d => (d.GetProperty("address").GetString()!, d.GetProperty("port").GetInt32())))),
                (name, string.Join(' ', dials)));
        }
    }

    [Fact]
    public void Every_webhook_waits_for_its_resolver_as_long_as_the_reference()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_connectors_golden.json")));
        var expected = golden.RootElement.GetProperty("webhook_dns_timeouts");
        Assert.Equal(3, expected.EnumerateObject().Count());
        Assert.Equal(expected.GetProperty("registration_s").GetDouble(), WebhookEgressPolicy.DefaultResolveTimeout.TotalSeconds);
        Assert.Equal(expected.GetProperty("delivery_s").GetDouble(), WebhookEgressPolicy.DeliveryResolveTimeout.TotalSeconds);
        Assert.Equal(expected.GetProperty("operator_guard_s").GetDouble(), EgressGuard.ResolveTimeout.TotalSeconds);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_resolver_that_never_answers_is_a_refusal(bool blocksItsThread)
    {
        var (resolve, timeout) = (EgressGuard.ResolveHostAsync, EgressGuard.ResolveTimeout);
        using var release = new ManualResetEventSlim();
        EgressGuard.ResolveTimeout = TimeSpan.FromMilliseconds(50);
        EgressGuard.ResolveHostAsync = (_, _) =>
        {
            if (blocksItsThread)
            {
                release.Wait();
            }

            return new TaskCompletionSource<IPAddress[]>().Task;
        };
        try
        {
            await Assert.ThrowsAsync<InvalidOperationException>(
                () => EgressGuard.AssertWebhookTargetAllowedAsync("https://ops.example/in").WaitAsync(TimeSpan.FromSeconds(10)));
            await Assert.ThrowsAsync<InvalidOperationException>(
                () => EgressGuard.AssertConnectorTargetAllowedAsync("ops.example").WaitAsync(TimeSpan.FromSeconds(10)));
        }
        finally
        {
            release.Set();
            (EgressGuard.ResolveHostAsync, EgressGuard.ResolveTimeout) = (resolve, timeout);
        }
    }

    [Fact]
    public async Task A_redirect_is_not_followed_and_a_connection_is_not_reused()
    {
        using var receiver = new TcpListener(IPAddress.Loopback, 0);
        receiver.Start();
        using var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromSeconds(10)));
        var url = $"http://hook.example:{((IPEndPoint)receiver.LocalEndpoint).Port}/in";
        for (var i = 0; i < 2; i++)
        {
            using var request = new HttpRequestMessage(HttpMethod.Post, url);
            PinnedHttp.Pin(request, [IPAddress.Loopback]);
            var answered = AnswerAsync(receiver, null, "302 Found\r\nLocation: http://169.254.169.254/");
            using var response = await http.SendAsync(request);
            Assert.Equal(HttpStatusCode.Found, response.StatusCode);
            await answered;
        }
    }

    [Fact]
    public async Task Nothing_is_dialled_for_a_request_nobody_pinned()
    {
        using var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromSeconds(10)));
        await Assert.ThrowsAsync<HttpRequestException>(() => http.GetAsync("http://127.0.0.1/"));
    }

    [Fact]
    public async Task An_address_that_never_answers_leaves_time_for_the_next()
    {
        using var receiver = new TcpListener(IPAddress.Loopback, 0);
        receiver.Start();
        using var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromMilliseconds(200), async (to, ct) =>
        {
            if (to.Address.Equals(IPAddress.Loopback))
            {
                var tcp = new TcpClient();
                await tcp.ConnectAsync((IPEndPoint)receiver.LocalEndpoint, ct);
                return tcp.GetStream();
            }

            await Task.Delay(Timeout.Infinite, ct);
            throw new InvalidOperationException("unreachable");
        }));
        using var request = new HttpRequestMessage(HttpMethod.Post, "http://hook.example/");
        PinnedHttp.Pin(request, [IPAddress.Parse("192.0.2.1"), IPAddress.Loopback]);
        var answered = AnswerAsync(receiver, null, "204 No Content");
        using var response = await http.SendAsync(request);
        Assert.Equal(HttpStatusCode.NoContent, response.StatusCode);
        await answered;
    }
}
