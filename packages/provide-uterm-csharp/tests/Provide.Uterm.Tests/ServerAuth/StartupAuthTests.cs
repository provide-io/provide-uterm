//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Cli;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Which auth settings a server starts with, for one built from its config and for
/// <c>uterm server</c>, against the auth_startup section of
/// testdata/security_identity_golden.json: what Python says of the same settings.
/// </summary>
public sealed class StartupAuthTests
{
    private static readonly List<JsonElement> Rows =
        [.. JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_identity_golden.json")))
            .RootElement.GetProperty("auth_startup").EnumerateArray()];

    private static string Config(JsonElement row)
    {
        // JSON reads the same in TOML, but for a character written as two escapes.
        static string Raw(JsonElement value) => Regex.Replace(
            value.GetRawText(), @"\\ud[89ab]..\\ud[c-f]..", pair => JsonSerializer.Deserialize<string>($"\"{pair}\"")!);
        var auth = row.GetProperty("auth").EnumerateObject().Where(p => p.Value.ValueKind != JsonValueKind.Null);
        var path = Path.Combine(Directory.CreateTempSubdirectory("uterm-startup-").FullName, "server.toml");
        // The rows are about the auth settings alone, so nothing else may refuse them.
        File.WriteAllLines(path, [
            "environment = 'dev'", "[server]", $"host = {Raw(row.GetProperty("host"))}", "port = 0",
            "[auth]", .. auth.Select(p => $"{p.Name} = {Raw(p.Value)}"),
        ]);
        return path;
    }

    /// <summary>pydantic writes this before what the schema itself refuses.</summary>
    private static string? Refusal(JsonElement row) =>
        row.GetProperty("error").GetString()?.Replace("Value error, ", "", StringComparison.Ordinal);

    [Fact]
    public void A_server_built_from_its_config_starts_or_says_why_not()
    {
        Assert.Equal(423, Rows.Count);
        var wrong = new List<string>();
        foreach (var row in Rows)
        {
            var refused = Record.Exception(() => ServerFactory.CreateFromConfig(ConfigLoader.Load(Config(row))))?.Message;
            if (refused != Refusal(row)) wrong.Add($"{row}\n  got {refused}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>A program that builds its own configuration has no file whose values were checked.</summary>
    [Theory]
    [InlineData("auth.identity_provider: Input should be 'local' or 'webhook'")]
    [InlineData("auth.webhook_idp_on_failure: Input should be 'deny' or 'viewer'")]
    [InlineData("environment: Input should be 'dev' or 'production'")]
    [InlineData("security.mode: Input should be 'strict' or 'dev'")]
    public void A_configuration_that_was_never_a_file_is_held_to_the_same_values(string refusal)
    {
        var config = UtermServerConfig.Default();
        switch (refusal[..refusal.IndexOf(':')])
        {
            case "auth.identity_provider": config.Auth.IdentityProvider = "other"; break;
            case "auth.webhook_idp_on_failure": config.Auth.WebhookIdpOnFailure = "other"; break;
            case "environment": config.Environment = "other"; break;
            default: config.Security.Mode = "other"; break;
        }

        Assert.Equal(refusal, Assert.Throws<ArgumentException>(() => ServerFactory.CreateFromConfig(config)).Message);
    }

    [Fact]
    public void The_server_command_starts_or_says_why_not()
    {
        var wrong = new List<string>();
        foreach (var row in Rows)
        {
            var refusal = Refusal(row);
            if (refusal is null && row.GetProperty("host").GetString() is not ("127.0.0.1" or "::1"))
            {
                continue; // it would listen on every interface of this machine, or on none
            }

            using var said = new StringWriter();
            using var errors = new StringWriter();
            var code = Root.Execute(["server", "--config", Config(row), "--once"], said, errors);
            var expected = refusal is null ? (0, "") : (1, $"error: {refusal}{Environment.NewLine}");
            if ((code, errors.ToString()) != expected) wrong.Add($"{row}\n  got {code} {errors}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>The command's own host counts, not the file's.</summary>
    [Fact]
    public void The_server_command_judges_the_host_it_is_given()
    {
        using var errors = new StringWriter();
        Assert.Equal(1, Root.Execute(["server", "--host", "0.0.0.0", "--once"], TextWriter.Null, errors));
        Assert.StartsWith("error: auth.mode='dev_token' is only permitted", errors.ToString(), StringComparison.Ordinal);
    }

    /// <summary>What the rows leave alone.</summary>
    [Theory]
    [InlineData("identity_provider = 'ldap'", "auth.identity_provider: Input should be 'local' or 'webhook'")]
    [InlineData("webhook_idp_on_failure = 'admin'", "auth.webhook_idp_on_failure: Input should be 'deny' or 'viewer'")]
    [InlineData("identity_provider = 'webhook'\nwebhook_idp_secret = 's'", "auth.webhook_idp_url is required when auth.identity_provider='webhook'")]
    [InlineData("webhook_idp_url = 'ftp://idp.invalid/'", "auth.webhook_idp_url must use http(s)")]
    [InlineData("jwt_jwks_url = 'http://idp.invalid/'", "auth.jwt_jwks_url must use https:// (cleartext http:// is only allowed for loopback hosts)")]
    public void An_unusable_identity_provider_is_refused(string setting, string refusal)
    {
        var path = Path.Combine(Directory.CreateTempSubdirectory("uterm-startup-").FullName, "server.toml");
        File.WriteAllLines(path, ["[auth]", "mode = 'dev_token'", setting]);
        Assert.Equal(refusal, Assert.Throws<ArgumentException>(() => ServerFactory.CreateFromConfig(ConfigLoader.Load(path))).Message);
    }

    /// <summary>A signing key of spaces is one anybody can guess, so no token is checked against it.</summary>
    [Fact]
    public async Task A_blank_signing_key_is_a_missing_one()
    {
        var provider = new LocalIdentityProvider(new AuthConfig { Mode = "jwt", JwtPublicKeyPem = new string(' ', 40) });
        var refused = await Assert.ThrowsAnyAsync<Exception>(() => provider.PrincipalFromJwtTokenAsync("a.b.c"));
        Assert.Contains("must be configured", refused.Message, StringComparison.Ordinal);
    }

    /// <summary>
    /// Such a server starts, as in Python, and lets in whoever holds an API key.
    /// It never takes a token, though it is given one that a jwt server accepts:
    /// everybody else is nobody.
    /// </summary>
    [Theory]
    [InlineData("api_key")]
    [InlineData("webhook")]
    public async Task A_mode_without_tokens_accepts_only_an_API_key(string mode)
    {
        var config = UtermServerConfig.Default();
        var token = DevIdp.Setup(config.Auth);
        config.Auth.Mode = mode;
        config.Auth.ApiKeysEnabled = true;
        var (server, _) = ServerFactory.CreateFromConfig(config);
        await using (server)
        {
            server.Build([$"http://{System.Net.IPAddress.Loopback}:0"]);
            await server.StartAsync();
            async Task<int> Status(string header, string value)
            {
                using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
                http.DefaultRequestHeaders.TryAddWithoutValidation(header, value);
                using var answer = await http.GetAsync("/api/sessions");
                return (int)answer.StatusCode;
            }

            var (key, _) = server.ApiKeysForTests.Create("ops", StringSet.Of("admin"), tenantId: "acme");
            Assert.Equal(200, await Status("X-API-Key", key));
            Assert.Equal(401, await Status("Authorization", "Bearer " + token));
            Assert.Equal(401, await Status("Cookie", $"{config.Auth.TokenCookie}={token}"));
        }
    }

    /// <summary>A program may build its provider without the checks of a server.</summary>
    [Fact]
    public async Task A_mode_nobody_knows_is_an_error()
    {
        var provider = new LocalIdentityProvider(new AuthConfig { Mode = "unheard-of" });
        var refused = await Assert.ThrowsAsync<InvalidOperationException>(() => provider.AuthenticateAsync(new AuthRequest()));
        Assert.Equal("unknown auth mode: \"unheard-of\"", refused.Message);
    }
}
