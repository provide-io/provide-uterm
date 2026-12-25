//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// Which sockets the webhooks an operator configures open, against
/// testdata/security_connectors_golden.json, a copy of the TypeScript corpus that
/// gen_security_connectors_golden.py records from Python.
/// </summary>
public sealed class WebhookOperatorPinnedTests
{
    private static readonly PolicyContext Context = new() { WorkerId = "w" };

    /// <summary>
    /// The kinds of the corpus this port has. It has no discovery and no
    /// recording webhook, no capture-owner hook, no telemetry webhook and
    /// no behavioral audit.
    /// </summary>
    private static readonly Dictionary<string, Func<string, HttpClient, Task>> Kinds = new()
    {
        ["authorization"] = (url, http) =>
        {
            using var provider = new WebhookAuthorizationProvider(url, "", httpClient: http);
            provider.IsAdmin(new Principal { SubjectId = "alice" });
            return Task.CompletedTask;
        },
        ["identity_provider"] = async (url, http) =>
        {
            using var provider = new WebhookIdentityProvider(new() { WebhookIdpUrl = url }, httpClient: http);
            Assert.Equal("anonymous", (await provider.AuthenticateAsync(new AuthRequest())).SubjectId);
        },
        ["jwks"] = (url, http) => Assert.ThrowsAsync<Microsoft.IdentityModel.Tokens.SecurityTokenException>(
            () => new JwksClient(url, httpClient: http).KeyAsync("k1")),
        ["input_policy"] = (url, http) =>
            new WebhookPolicyGate(new OperatorWebhook(url, httpClient: http)).InterceptInputAsync("ls", Context),
        ["fanout_policy"] = (url, http) =>
            new WebhookFanoutPolicyGate(new OperatorWebhook(url, httpClient: http)).InterceptFanoutAsync("ls", Context, null),
        ["output_policy"] = (url, http) =>
            new WebhookOutputPolicyGate(new OperatorWebhook(url, httpClient: http)).GetRedactionRulesAsync(Context),
    };

    [Fact]
    public async Task Every_operator_webhook_dials_only_the_addresses_that_were_checked()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var rows = golden.RootElement.GetProperty("operator_webhooks").EnumerateArray().ToList();
        Assert.Equal(5, rows.Count);
        var saved = EgressGuard.ResolveHostAsync;
        try
        {
            foreach (var row in rows)
            {
                var recorded = row.GetProperty("kinds").EnumerateArray().Select(k => k.GetString()!).ToList();
                Assert.Equal(12, recorded.Count);
                Assert.Subset(recorded.ToHashSet(), Kinds.Keys.ToHashSet());
                foreach (var (kind, call) in Kinds)
                {
                    await ReplayAsync(row, kind, call);
                }
            }
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }
    }

    private static async Task ReplayAsync(JsonElement row, string kind, Func<string, HttpClient, Task> call)
    {
        // A second lookup gets another answer, which must not be used.
        var asked = 0;
        var resolved = row.GetProperty("resolved").EnumerateArray().Select(a => IPAddress.Parse(a.GetString()!)).ToArray();
        EgressGuard.ResolveHostAsync = (_, _) => Task.FromResult(asked++ == 0 ? resolved : [IPAddress.Parse("169.254.169.254")]);

        var unreachable = row.GetProperty("unreachable").EnumerateArray().Select(a => a.GetString()).ToList();
        var dials = new List<string>();
        using var http = new HttpClient(PinnedHttp.CreateHandler(TimeSpan.FromSeconds(5), dial: (to, _) =>
        {
            dials.Add($"{to.Address}:{to.Port}");
            return unreachable.Contains(to.Address.ToString())
                ? throw new SocketException((int)SocketError.ConnectionRefused)
                : Task.FromResult<Stream>(new MemoryStream());
        }));
        await call(row.GetProperty("url").GetString()!, http);

        // The Host header and the TLS name are those of the URL whoever dials: see WebhookDeliveryPinnedTests.
        var expected = row.GetProperty("dials").EnumerateArray()
            .Select(d => $"{d.GetProperty("address").GetString()}:{d.GetProperty("port").GetInt32()}");
        Assert.Equal(
            (row.GetProperty("name").GetString(), kind, string.Join(' ', expected)),
            (row.GetProperty("name").GetString(), kind, string.Join(' ', dials)));
    }

    /// <summary>An HTTP server that allows whatever it is asked, and counts the connections.</summary>
    internal sealed class Endpoint : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);

        public Endpoint()
        {
            _listener.Start();
            _ = ServeAsync();
        }

        public int Port => ((IPEndPoint)_listener.LocalEndpoint).Port;

        public int Connections { get; private set; }

        private async Task ServeAsync()
        {
            while (true)
            {
                using var client = await _listener.AcceptTcpClientAsync();
                Connections++;
                _ = await client.GetStream().ReadAsync(new byte[8192]);
                await client.GetStream().WriteAsync(Encoding.ASCII.GetBytes(
                    "HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"allow\":true}"));
            }
        }

        public void Dispose() => _listener.Dispose();
    }

    [Fact]
    public void The_environments_proxy_is_ignored()
    {
        using var engine = new Endpoint();
        using var proxy = new Endpoint();
        var names = new[] { "HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy" };
        var saved = names.Select(Environment.GetEnvironmentVariable).ToList();
        var savedProxy = HttpClient.DefaultProxy;
        try
        {
            // The runtime reads the environment once; this is what it would have read.
            foreach (var name in names)
            {
                Environment.SetEnvironmentVariable(name, $"http://127.0.0.1:{proxy.Port}");
            }

            HttpClient.DefaultProxy = new WebProxy("127.0.0.1", proxy.Port);
            using var authz = new WebhookAuthorizationProvider($"http://127.0.0.1:{engine.Port}/", "");
            Assert.True(authz.IsAdmin(new Principal { SubjectId = "alice" }));
            Assert.Equal((1, 0), (engine.Connections, proxy.Connections));
        }
        finally
        {
            HttpClient.DefaultProxy = savedProxy;
            foreach (var (name, value) in names.Zip(saved))
            {
                Environment.SetEnvironmentVariable(name, value);
            }
        }
    }
}
