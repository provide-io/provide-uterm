//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Http.Headers;
using System.Text.Json;
using Microsoft.AspNetCore.Http;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.Server;

[Collection("UTERM_TEST_MODE")]
public class LoginTicketsTests
{
    [Fact]
    public void Store_IssueAndConsume_IsSingleUse()
    {
        var clock = new ManualClock();
        clock.SetMonotonic(100);
        var store = new LoginTicketStore(ttlS: 120, maxEntries: 256, clock: clock);

        var ticket = store.Issue("  jwt-token-abc  ");
        Assert.False(string.IsNullOrWhiteSpace(ticket));
        Assert.DoesNotContain('=', ticket);
        Assert.DoesNotContain('+', ticket);
        Assert.DoesNotContain('/', ticket);
        Assert.Equal(1, store.Count);

        var first = store.Consume(ticket);
        Assert.Equal("jwt-token-abc", first);
        Assert.Equal(0, store.Count);

        // Reuse fails.
        Assert.Null(store.Consume(ticket));
    }

    [Fact]
    public void Store_ExpiredTicket_ReturnsNull()
    {
        var clock = new ManualClock();
        clock.SetMonotonic(100);
        var store = new LoginTicketStore(ttlS: 60, maxEntries: 16, clock: clock);

        var ticket = store.Issue("tok-exp");
        clock.SetMonotonic(160); // exact expiry boundary (expires_at <= now)
        Assert.Null(store.Consume(ticket));
        Assert.Equal(0, store.Count);
    }

    [Fact]
    public void Store_EvictsOldestAtCapacity()
    {
        var clock = new ManualClock();
        clock.SetMonotonic(10);
        var store = new LoginTicketStore(ttlS: 120, maxEntries: 2, clock: clock);

        var t1 = store.Issue("tok-1");
        var t2 = store.Issue("tok-2");
        var t3 = store.Issue("tok-3");

        Assert.Equal(2, store.Count);
        Assert.Null(store.Consume(t1)); // evicted
        Assert.Equal("tok-2", store.Consume(t2));
        Assert.Equal("tok-3", store.Consume(t3));
    }

    [Fact]
    public void Store_Validation_And_EmptyCandidate()
    {
        Assert.Throws<ArgumentOutOfRangeException>(() => new LoginTicketStore(ttlS: 0));
        Assert.Throws<ArgumentOutOfRangeException>(() => new LoginTicketStore(ttlS: -5));
        Assert.Throws<ArgumentOutOfRangeException>(() => new LoginTicketStore(maxEntries: 0));

        var store = new LoginTicketStore();
        Assert.Throws<ArgumentException>(() => store.Issue("   "));
        Assert.Null(store.Consume(""));
        Assert.Null(store.Consume("   "));
        Assert.Null(store.Consume(null));
    }

    [Fact]
    public void Store_ConcurrentConsume_OnlyOneWinner()
    {
        var store = new LoginTicketStore();
        var ticket = store.Issue("concurrent-token");
        var wins = 0;

        Parallel.For(0, 32, _ =>
        {
            if (store.Consume(ticket) is not null)
            {
                Interlocked.Increment(ref wins);
            }
        });

        Assert.Equal(1, wins);
    }

    [Theory]
    [InlineData("127.0.0.1", true)]
    [InlineData("127.0.0.42", true)]
    [InlineData("::1", true)]
    [InlineData("[::1]", true)]
    [InlineData("::ffff:127.0.0.1", true)]
    [InlineData("localhost", true)]
    [InlineData("LOCALHOST", true)]
    [InlineData("192.168.1.10", false)]
    [InlineData("10.0.0.1", false)]
    [InlineData("example.com", false)]
    [InlineData("", false)]
    [InlineData(null, false)]
    public void IsLoopbackPeer_MatchesContract(string? host, bool expected)
    {
        Assert.Equal(expected, LoginTickets.IsLoopbackPeer(host));
    }

    [Fact]
    public void IsLoopbackRequest_ChecksRemoteIpAndForwardingHeaders()
    {
        var ctx = new DefaultHttpContext();
        ctx.Connection.RemoteIpAddress = IPAddress.Loopback;
        Assert.True(LoginTickets.IsLoopbackRequest(ctx));

        ctx.Connection.RemoteIpAddress = IPAddress.IPv6Loopback;
        Assert.True(LoginTickets.IsLoopbackRequest(ctx));

        ctx.Connection.RemoteIpAddress = IPAddress.Loopback.MapToIPv6();
        Assert.True(LoginTickets.IsLoopbackRequest(ctx));

        ctx.Request.Headers["X-Forwarded-For"] = "127.0.0.1";
        Assert.False(LoginTickets.IsLoopbackRequest(ctx));
        ctx.Request.Headers.Remove("X-Forwarded-For");

        ctx.Request.Headers["Forwarded"] = "for=127.0.0.1";
        Assert.False(LoginTickets.IsLoopbackRequest(ctx));
        ctx.Request.Headers.Remove("Forwarded");

        ctx.Connection.RemoteIpAddress = IPAddress.Parse("192.0.2.55");
        Assert.False(LoginTickets.IsLoopbackRequest(ctx));

        ctx.Connection.RemoteIpAddress = null;
        Assert.False(LoginTickets.IsLoopbackRequest(ctx));
    }

    [Fact]
    public async Task Http_MintAndExchange_AppAndAuthTicketRoutes()
    {
        var clock = new ManualClock();
        clock.SetMonotonic(500);
        var cfg = UtermServerConfig.Default();
        cfg.Server.Host = "127.0.0.1";
        cfg.Server.Port = 0;

        var tempToken = Path.Combine(Path.GetTempPath(), $"uterm-ticket-test-{Guid.NewGuid():N}");
        var prevEnv = Environment.GetEnvironmentVariable("UTERM_DEV_TOKEN_PATH");
        Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", tempToken);
        try
        {
            var (server, devToken) = ServerFactory.CreateFromConfig(cfg, clock: clock);
            Assert.False(string.IsNullOrWhiteSpace(devToken));

            await using (server)
            {
                await server.StartAsync();
                var baseUrl = server.BaseAddress!;

                using var noRedirect = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false })
                {
                    BaseAddress = new Uri(baseUrl),
                };

                // 1. POST /auth/ticket without Bearer -> 401
                var unauthResp = await noRedirect.PostAsync("/auth/ticket", new ByteArrayContent(Array.Empty<byte>()));
                Assert.Equal(HttpStatusCode.Unauthorized, unauthResp.StatusCode);

                // 2. POST /auth/ticket with invalid Bearer -> 401
                using (var badReq = new HttpRequestMessage(HttpMethod.Post, "/auth/ticket"))
                {
                    badReq.Headers.Authorization = new AuthenticationHeaderValue("Bearer", "not-a-valid-jwt");
                    var badResp = await noRedirect.SendAsync(badReq);
                    Assert.Equal(HttpStatusCode.Unauthorized, badResp.StatusCode);
                }

                // 3. POST /auth/ticket with X-Forwarded-For -> 403
                using (var xffReq = new HttpRequestMessage(HttpMethod.Post, "/auth/ticket"))
                {
                    xffReq.Headers.Authorization = new AuthenticationHeaderValue("Bearer", devToken);
                    xffReq.Headers.TryAddWithoutValidation("X-Forwarded-For", "203.0.113.1");
                    var xffResp = await noRedirect.SendAsync(xffReq);
                    Assert.Equal(HttpStatusCode.Forbidden, xffResp.StatusCode);
                }

                // 4. POST /auth/ticket with valid Bearer -> 200 JSON {ticket, url, expires_in}
                string ticket;
                string loginPath;
                using (var mintReq = new HttpRequestMessage(HttpMethod.Post, "/auth/ticket"))
                {
                    mintReq.Headers.Authorization = new AuthenticationHeaderValue("Bearer", devToken);
                    var mintResp = await noRedirect.SendAsync(mintReq);
                    Assert.Equal(HttpStatusCode.OK, mintResp.StatusCode);
                    using var doc = JsonDocument.Parse(await mintResp.Content.ReadAsStringAsync());
                    ticket = doc.RootElement.GetProperty("ticket").GetString()!;
                    loginPath = doc.RootElement.GetProperty("url").GetString()!;
                    Assert.Equal(120, doc.RootElement.GetProperty("expires_in").GetInt32());
                    Assert.Equal($"/app/?ticket={ticket}", loginPath);
                }

                // 5. GET /app/?ticket=<t> with Forwarded header -> 403 (and ticket NOT consumed)
                using (var fwdReq = new HttpRequestMessage(HttpMethod.Get, loginPath))
                {
                    fwdReq.Headers.TryAddWithoutValidation("Forwarded", "for=198.51.100.1");
                    var fwdResp = await noRedirect.SendAsync(fwdReq);
                    Assert.Equal(HttpStatusCode.Forbidden, fwdResp.StatusCode);
                }

                // 6. GET /app/?ticket=<t> on loopback -> 303 to /app/ with HttpOnly; SameSite=Strict; Path=/ cookie
                var exchangeResp = await noRedirect.GetAsync(loginPath);
                Assert.Equal(HttpStatusCode.SeeOther, exchangeResp.StatusCode);
                Assert.Equal("/app/", exchangeResp.Headers.Location?.ToString());
                var setCookie = string.Join("; ", exchangeResp.Headers.GetValues("Set-Cookie"));
                Assert.Contains($"uterm_token={devToken}", setCookie, StringComparison.Ordinal);
                Assert.Contains("httponly", setCookie, StringComparison.OrdinalIgnoreCase);
                Assert.Contains("samesite=strict", setCookie, StringComparison.OrdinalIgnoreCase);
                Assert.Contains("path=/", setCookie, StringComparison.OrdinalIgnoreCase);

                // 7. Cookie actually authenticates GET /app/
                using (var appReq = new HttpRequestMessage(HttpMethod.Get, "/app/"))
                {
                    appReq.Headers.TryAddWithoutValidation("Cookie", $"uterm_token={devToken}");
                    var appResp = await noRedirect.SendAsync(appReq);
                    Assert.Equal(HttpStatusCode.OK, appResp.StatusCode);
                }

                // 8. Reusing the same ticket -> 401
                var reuseResp = await noRedirect.GetAsync(loginPath);
                Assert.Equal(HttpStatusCode.Unauthorized, reuseResp.StatusCode);

                // 9. GET /auth/ticket?ticket=<t2> -> 303 with cookie, then reuse -> 401
                var t2 = server.LoginTicketStore.Issue(devToken!);
                using var fresh = new HttpClient(new HttpClientHandler { AllowAutoRedirect = false }) { BaseAddress = new Uri(baseUrl) };
                var authTicketResp = await fresh.GetAsync($"/auth/ticket?ticket={t2}");
                Assert.Equal(HttpStatusCode.SeeOther, authTicketResp.StatusCode);
                Assert.Equal("/app/", authTicketResp.Headers.Location?.ToString());
                var authReuseResp = await noRedirect.GetAsync($"/auth/ticket?ticket={t2}");
                Assert.Equal(HttpStatusCode.Unauthorized, authReuseResp.StatusCode);

                // 10. Expired ticket -> 401
                var t3 = server.LoginTicketStore.Issue(devToken!);
                clock.SetMonotonic(500 + 121);
                var expiredResp = await noRedirect.GetAsync($"/auth/ticket?ticket={t3}");
                Assert.Equal(HttpStatusCode.Unauthorized, expiredResp.StatusCode);
            }
        }
        finally
        {
            Environment.SetEnvironmentVariable("UTERM_DEV_TOKEN_PATH", prevEnv);
            if (File.Exists(tempToken)) File.Delete(tempToken);
        }
    }

    [Fact]
    public void ExchangeResult_NonLoopbackRemoteIp_Returns403WithoutConsuming()
    {
        var store = new LoginTicketStore();
        var ticket = store.Issue("secret-jwt");
        var ctx = new DefaultHttpContext();
        ctx.Connection.RemoteIpAddress = IPAddress.Parse("198.51.100.7");

        var result = UtermServer.CreateTicketExchangeResult(ctx, ticket, store, UtermServerConfig.Default());
        Assert.NotNull(result);
        // Ticket must remain unconsumed after a 403 rejection.
        Assert.Equal("secret-jwt", store.Consume(ticket));
    }
}
