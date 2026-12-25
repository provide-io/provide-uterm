//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text.Json;
using Provide.Uterm.Cli;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A URL holds the credentials of whoever it calls, so the server shows none
/// whole: not in an answer, a log line, an error, or what a command prints.
/// </summary>
public sealed class ShownUrlTests
{
    private const string Password = "hunter2"; // pragma: allowlist secret
    private static readonly string Destination = $"http://user:{Password}@{IPAddress.Loopback}:9/hook?key={Password}"; // pragma: allowlist secret
    private static readonly string Shown = $"http://***@{IPAddress.Loopback}:9/hook?***";

    [Fact]
    public void A_URL_is_shown_as_python_shows_it()
    {
        var rows = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_requests_golden.json")))
            .RootElement.GetProperty("shown_urls").EnumerateArray().ToList();
        Assert.Equal(12, rows.Count);
        Assert.Equal(
            rows.Select(row => (row.GetProperty("url").GetString(), row.GetProperty("shown").GetString())),
            rows.Select(row => (row.GetProperty("url").GetString(), (string?)ConnectorSecrets.DisplayUrl(row.GetProperty("url").GetString()!))));
    }

    /// <summary>What cannot be read may hold a password anywhere. As <c>urllib.parse</c> reads each of these.</summary>
    [Theory]
    [InlineData("https://example.com:/x", "https://example.com:/x")]
    [InlineData("https://example.com:65535/x", "https://example.com:65535/x")]
    [InlineData("https://example.com:0000080/x", "https://example.com:0000080/x")]
    [InlineData("https://[fe80::1%25eth0]/x", "https://[fe80::1%25eth0]/x")]
    [InlineData("https://example.com:65536/x", "***")]
    [InlineData("https://example.com:99999999999999999999/x", "***")]
    [InlineData("https://example.com:80:90/x", "***")]
    [InlineData("https://example.com:hunter2", "***")]
    [InlineData("https://example.com]/x", "***")]
    [InlineData("https://[example.com]/x", "***")]
    [InlineData("https://[127.0.0.1]/x", "***")]
    [InlineData("https://hunter2[@example.com/x", "***")]
    public void A_URL_that_cannot_be_read_is_masked_whole(string url, string shown) =>
        Assert.Equal(shown, ConnectorSecrets.DisplayUrl(url));

    [Fact]
    public async Task The_answers_about_a_webhook_mask_its_credentials()
    {
        await using var s = await Coverage100.C100Server.StartAsync();
        using var admin = s.Http(s.AdminToken);
        var route = $"/api/sessions/{Coverage100.C100Server.Session}/webhooks";

        var registered = await admin.PostAsync(route, Coverage100.C100Server.Json(new { url = Destination }));
        using var answer = JsonDocument.Parse(await registered.Content.ReadAsStringAsync());
        using var list = JsonDocument.Parse(await admin.GetStringAsync(route));

        Assert.Equal(Shown, answer.RootElement.GetProperty("url").GetString());
        Assert.Equal(Shown, list.RootElement.GetProperty("webhooks")[0].GetProperty("url").GetString());
    }

    private sealed class Answers(params Func<HttpResponseMessage>[] answers) : HttpMessageHandler
    {
        private int _next;

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(answers[_next++]());
    }

    /// <summary>A public address when the webhook is registered, and cloud metadata from then on.</summary>
    private sealed class Rebinding : IHostResolver
    {
        private int _asked;

        public Task<IReadOnlyList<IPAddress>> ResolveAsync(string host, CancellationToken cancellationToken = default) =>
            Task.FromResult<IReadOnlyList<IPAddress>>(
                [IPAddress.Parse(Interlocked.Increment(ref _asked) == 1 ? "93.184.216.34" : "169.254.169.254")]);
    }

    private static async Task<List<string>> LoggedUntil(
        string last, string url, int events, Func<string, bool>? shared = null, IHostResolver? resolver = null, HttpMessageHandler? transport = null)
    {
        var bus = new EventBus();
        var logged = new List<string>();
        var done = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var manager = new WebhookManager(true, resolver, shared, delivery: new WebhookDeliveryOptions
        {
            EventBus = bus,
            RetryDelays = [TimeSpan.Zero],
            Transport = transport,
            OnLog = (_, message) =>
            {
                lock (logged) logged.Add(message);
                if (message.StartsWith(last, StringComparison.Ordinal)) done.TrySetResult();
            },
        });
        manager.Register("s1", url, null, null, null);
        for (var seq = 1; seq <= events; seq++)
        {
            bus.Enqueue("s1", new Dictionary<string, object?> { ["type"] = "term", ["seq"] = seq });
        }

        await done.Task.WaitAsync(TimeSpan.FromSeconds(10));
        lock (logged) return [.. logged];
    }

    [Fact]
    public async Task No_log_line_about_a_webhook_holds_its_credentials()
    {
        var answers = new Answers(
            () => new HttpResponseMessage(HttpStatusCode.InternalServerError), () => throw new HttpRequestException("refused"));
        var named = $"http://user:{Password}@hooks.example/hook?key={Password}"; // pragma: allowlist secret
        List<string> logged =
        [
            .. await LoggedUntil("webhook_delivery_giving_up", Destination, 1, transport: answers),
            .. await LoggedUntil("webhook_delivery_blocked", Destination, 1, shared: _ => true),
            .. await LoggedUntil("webhook_auto_unregistered", named, 20, resolver: new Rebinding()),
        ];

        Assert.Equal(
            ["webhook_auto_unregistered", "webhook_delivery_blocked", "webhook_delivery_error",
             "webhook_delivery_failed", "webhook_delivery_giving_up"],
            logged.Select(line => line.Split(' ')[0]).Distinct().Order(StringComparer.Ordinal));
        Assert.All(logged, line => Assert.Contains("url=http://***@", line, StringComparison.Ordinal));
        Assert.All(logged, line => Assert.DoesNotContain(Password, line, StringComparison.Ordinal));
    }

    [Theory]
    [InlineData("http://user:hunter2@[fd00:ec2::254]/?key=hunter2", "'http://***@[fd00:ec2::254]/?***' resolves to a blocked metadata address")] // pragma: allowlist secret
    [InlineData("policy", "'policy' has no host")]
    [InlineData("http://user:hunter2/2@example.com/", "'***' has no host")] // pragma: allowlist secret
    [InlineData("http://user:hunter2@policy.invalid/?key=hunter2", "'http://***@policy.invalid/?***' could not be resolved")] // pragma: allowlist secret
    public async Task A_refused_policy_engine_is_named_without_its_credentials(string url, string refusal)
    {
        var refused = await Assert.ThrowsAsync<InvalidOperationException>(() => EgressGuard.AssertWebhookTargetAllowedAsync(url));
        Assert.Equal("webhook target " + refusal, refused.Message);
    }

    /// <summary>Nor does what it says of a URL that could not be connected to, or the cause of that.</summary>
    [Fact]
    public async Task A_failed_connect_is_told_of_as_python_tells_of_it()
    {
        var rows = JsonDocument.Parse(await File.ReadAllTextAsync(TestData.PathTo("ws_transport_golden.json")))
            .RootElement.GetProperty("shown_urls").EnumerateArray().ToList();
        Assert.Equal(10, rows.Count);

        // Nothing is asked of a name server, nor of a port that somebody may serve.
        static string Here(JsonElement row, string key) => row.GetProperty(key).GetString()!
            .Replace("h.example", $"{IPAddress.Loopback}", StringComparison.Ordinal).Replace(":8443", ":1", StringComparison.Ordinal)
            .Replace("]:8080", "]:1", StringComparison.Ordinal);
        foreach (var row in rows)
        {
            await using var transport = new WebSocketTransport();
            var options = new ConnectOptions { Ws = new WsOptions { Url = Here(row, "url") } };
            var failed = await Assert.ThrowsAsync<WebSocketException>(() => transport.ConnectAsync("", 0, options));
            Assert.Equal(Here(row, "message"), failed.Message);
            Assert.DoesNotContain("hunter", failed.ToString(), StringComparison.Ordinal);
            Assert.Equal(failed.Message.EndsWith("***", StringComparison.Ordinal), failed.InnerException is null);
        }
    }

    [Theory]
    [InlineData("listen", "ws://user:hunter2@127.0.0.1:9/ws?key=hunter2")] // pragma: allowlist secret
    [InlineData("listen", "ws://user:hunter2@127.0.0.1:9/ws?key=hunter2", "--protocol", "ssh")] // pragma: allowlist secret
    [InlineData("proxy", "--transport", "websocket", "--url", "ws://user:hunter2@127.0.0.1:9/ws?key=hunter2")] // pragma: allowlist secret
    public void A_command_prints_its_target_without_the_credentials(params string[] args)
    {
        using var said = new StringWriter();
        using var errors = new StringWriter();
        var code = Root.Execute([.. args, args[0] == "proxy" ? "--bind" : "--host", "127.0.0.1", "--port", $"{Coverage100.C100Server.FreePort()}", "--once"], said, errors);
        Assert.Equal((0, ""), (code, errors.ToString()));
        Assert.Contains("ws://***@127.0.0.1:9/ws?***", said.ToString(), StringComparison.Ordinal);
        Assert.DoesNotContain(Password, said.ToString(), StringComparison.Ordinal);
    }
}
