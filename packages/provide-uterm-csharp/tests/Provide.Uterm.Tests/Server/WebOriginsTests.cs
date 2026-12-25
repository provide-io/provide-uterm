//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// Which web pages may talk to the server (<c>server.allowed_origins</c>), as in
/// Python's <c>server/app/middleware.py</c>.
/// </summary>
public sealed class WebOriginsTests
{
    private static async Task WithServerAsync(string[] allowed, Func<Uri, string, Task> use)
    {
        var config = UtermServerConfig.Default();
        config.Server.AllowedOrigins = [.. allowed];
        var (server, token) = ServerFactory.CreateFromConfig(config);
        await using (server)
        {
            server.Build([$"http://{IPAddress.Loopback}:0"]);
            await server.StartAsync();
            await use(new Uri(server.BaseAddress!), token!);
        }
    }

    /// <summary>
    /// A browser sends the cookies of this server along with a WebSocket that any page
    /// opens, and no CORS rule stops it: only the server can tell the page is not its own.
    /// </summary>
    [Theory]
    [InlineData("https://evil.example", false)]
    [InlineData("null", false)]
    [InlineData("https://{0}", false)]
    [InlineData("http://{0}.evil.example", false)]
    [InlineData("", true)]
    [InlineData("http://{0}", true)]
    [InlineData("https://console.example", true, "https://Console.example/")]
    [InlineData("https://CONSOLE.example", true, "https://console.example")]
    [InlineData("https://evil.example", false, "https://console.example")]
    [InlineData("https://evil.example", true, "*")]
    public Task A_page_of_another_site_opens_no_socket(string origin, bool opens, params string[] allowed) =>
        WithServerAsync(allowed, async (address, token) =>
        {
            foreach (var path in new[] { "/ws/browser/provide-shell/term", "/ws/worker/w1/term", "/ws/human/vnc/none", "/tunnel/t1", "/ws/none" })
            {
                using var socket = new ClientWebSocket();
                socket.Options.CollectHttpResponseDetails = true;
                socket.Options.SetRequestHeader("Cookie", $"uterm_token={token}");
                if (origin.Length > 0)
                {
                    socket.Options.SetRequestHeader("Origin", string.Format(null, origin, address.Authority));
                }

                await Record.ExceptionAsync(() =>
                    socket.ConnectAsync(new UriBuilder(address) { Scheme = "ws", Path = path }.Uri, CancellationToken.None));
                var refused = socket.HttpStatusCode == HttpStatusCode.Forbidden;
                Assert.Equal((path, opens), (path, !refused));
                if (path.StartsWith("/ws/browser", StringComparison.Ordinal))
                {
                    Assert.Equal(opens, socket.State == WebSocketState.Open);
                }
            }
        });

    private static async Task<(int Status, string Body, Dictionary<string, string> Headers)> SendAsync(
        Uri address, HttpMethod method, params (string Name, string Value)[] headers)
    {
        using var http = new HttpClient();
        using var request = new HttpRequestMessage(method, new Uri(address, "/api/health"));
        foreach (var (name, value) in headers)
        {
            request.Headers.TryAddWithoutValidation(name, value);
        }

        using var answer = await http.SendAsync(request);
        var said = answer.Headers
            .Where(h => h.Key.StartsWith("Access-Control-", StringComparison.OrdinalIgnoreCase) || h.Key == "Vary")
            .ToDictionary(h => h.Key, h => string.Join(", ", h.Value));
        return ((int)answer.StatusCode, await answer.Content.ReadAsStringAsync(), said);
    }

    [Fact]
    public Task A_listed_page_may_read_an_answer() => WithServerAsync(["https://console.example"], async (address, _) =>
    {
        var (status, _, headers) = await SendAsync(address, HttpMethod.Get, ("Origin", "https://console.example"));
        Assert.Equal(200, status);
        Assert.Equal(
            new Dictionary<string, string>
            {
                ["Access-Control-Allow-Origin"] = "https://console.example",
                ["Access-Control-Allow-Credentials"] = "true",
                ["Vary"] = "Origin",
            },
            headers);

        (status, _, headers) = await SendAsync(address, HttpMethod.Get, ("Origin", "https://evil.example"));
        Assert.Equal(200, status);
        Assert.False(headers.ContainsKey("Access-Control-Allow-Origin"));
        Assert.False((await SendAsync(address, HttpMethod.Get)).Headers.ContainsKey("Access-Control-Allow-Origin"));
    });

    [Theory]
    [InlineData("https://console.example", "POST", "Authorization, X-Request-ID", 200, "OK")]
    [InlineData("https://console.example", "GET", null, 200, "OK")]
    [InlineData("https://evil.example", "GET", null, 400, "Disallowed CORS origin")]
    [InlineData("https://evil.example", "DELETE", "x-other", 400, "Disallowed CORS origin, method, headers")]
    public Task A_preflight_says_what_a_page_may_send(string origin, string method, string? wanted, int status, string body) =>
        WithServerAsync(["https://console.example"], async (address, _) =>
        {
            List<(string, string)> asked = [("Origin", origin), ("Access-Control-Request-Method", method)];
            if (wanted is not null)
            {
                asked.Add(("Access-Control-Request-Headers", wanted));
            }

            var answer = await SendAsync(address, HttpMethod.Options, [.. asked]);
            Assert.Equal((status, body), (answer.Status, answer.Body));
            Assert.Equal(origin.Contains("console", StringComparison.Ordinal) ? origin : null, answer.Headers.GetValueOrDefault("Access-Control-Allow-Origin"));
            Assert.Equal("GET, POST, OPTIONS", answer.Headers["Access-Control-Allow-Methods"]);
            Assert.Equal("Accept, Accept-Language, Authorization, Content-Language, Content-Type, X-Request-ID", answer.Headers["Access-Control-Allow-Headers"]);
            Assert.Equal("600", answer.Headers["Access-Control-Max-Age"]);
        });

    /// <summary>Without a list there is no CORS, and OPTIONS is a method like any other.</summary>
    [Fact]
    public Task No_page_is_told_anything_unless_one_is_listed() => WithServerAsync([], async (address, _) =>
    {
        (string, string)[] asked = [("Origin", "https://console.example"), ("Access-Control-Request-Method", "GET")];
        Assert.Empty((await SendAsync(address, HttpMethod.Get, asked)).Headers);
        var (status, _, headers) = await SendAsync(address, HttpMethod.Options, asked);
        Assert.Equal((405, 0), (status, headers.Count));
    });
}
