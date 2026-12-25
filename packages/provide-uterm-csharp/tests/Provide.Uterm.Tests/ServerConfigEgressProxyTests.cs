//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>
/// <c>security.egress_proxy_url</c> against the SecurityConfig rows of the
/// TypeScript package's configschema_golden.json, recorded from Python.
/// </summary>
public sealed class ServerConfigEgressProxyTests
{
    private static UtermServerConfig Load(JsonElement value)
    {
        var path = Path.GetTempFileName();
        try
        {
            // A JSON scalar without escapes other than \n and \\ is a TOML one too.
            File.WriteAllText(path, $"[security]\negress_proxy_url = {value.GetRawText()}\n");
            return ConfigLoader.Load(path);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void The_setting_is_read_and_refused_like_the_reference()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(ServerConfigNestedKeyTests.LocateGolden()));
        var rows = golden.RootElement.GetProperty("cases").EnumerateArray()
            .Where(r => r.GetProperty("model").GetString() == "SecurityConfig"
                && r.GetProperty("kwargs").TryGetProperty("egress_proxy_url", out _))
            .ToList();
        Assert.Equal(24, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var value = row.GetProperty("kwargs").GetProperty("egress_proxy_url");
            if (row.TryGetProperty("accepted", out var accepted))
            {
                Assert.Equal(
                    (name, accepted.GetProperty("egress_proxy_url").GetString()),
                    (name, Load(value).Security.EgressProxyUrl?.ToString()));
                continue;
            }

            var error = Assert.Single(row.GetProperty("errors").EnumerateArray().ToList());
            var message = error.GetProperty("msg").GetString()!;
            var expected = error.GetProperty("type").GetString() == "value_error"
                ? message["Value error, ".Length..]
                : "security.egress_proxy_url: " + message;
            var refused = Record.Exception(() => Load(value));
            Assert.Equal((name, expected), (name, refused?.Message));
        }
    }

    [Theory]
    [InlineData("http://")]
    [InlineData("http://proxy.example:")]
    [InlineData("http://proxy.example:-1")]
    [InlineData("http://proxy.example:+1")]
    [InlineData("http://[::1:3128")]
    [InlineData("http://127.1:3128")]
    [InlineData("http://ops:hunter2@prox%79.example:3128")] // pragma: allowlist secret
    public void A_value_that_could_be_read_in_two_ways_is_refused_without_quoting_it(string value)
    {
        var refused = Assert.Throws<ArgumentException>(() => EgressProxy.Parse(value));
        Assert.DoesNotContain("hunter2", refused.Message, StringComparison.Ordinal);
        Assert.StartsWith("security.egress_proxy_url ", refused.Message, StringComparison.Ordinal);
    }

    [Fact]
    public void The_credentials_are_in_no_dump_of_the_setting()
    {
        var proxy = EgressProxy.Parse("HTTP://o%70s:hunter%32@Proxy.example:3128/"); // pragma: allowlist secret
        Assert.Equal("Basic b3BzOmh1bnRlcjI=", proxy.Authorization); // pragma: allowlist secret
        Assert.Equal("HTTP://***@Proxy.example:3128/", proxy.ToString());
        Assert.DoesNotContain("hunter", JsonSerializer.Serialize(new SecurityConfig { EgressProxyUrl = proxy }), StringComparison.Ordinal);
    }
}
