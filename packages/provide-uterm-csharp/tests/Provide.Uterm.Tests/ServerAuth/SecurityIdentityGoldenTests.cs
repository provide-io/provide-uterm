//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.JsonWebTokens;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Who a caller is taken to be, against testdata/security_identity_golden.json, a
/// copy of the TypeScript corpus that gen_security_identity_golden.py records
/// from Python. Its ssh_gateway section is replayed by SshGatewayIdentityTests.
/// </summary>
public sealed class SecurityIdentityGoldenTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_identity_golden.json"))).RootElement;

    private static List<JsonElement> Rows(string section, int count)
    {
        var rows = Golden.GetProperty(section).EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static string Name(JsonElement row) => row.GetProperty("name").GetString()!;

    private static Dictionary<string, string> Strings(JsonElement map) =>
        map.EnumerateObject().ToDictionary(p => p.Name, p => p.Value.GetString()!);

    [Fact]
    public async Task Header_mode_believes_cookies_only_when_the_proxy_said_nothing()
    {
        var provider = new LocalIdentityProvider(new AuthConfig { Mode = "header" });
        foreach (var row in Rows("header_mode", 9))
        {
            var name = Name(row);
            var principal = await provider.AuthenticateAsync(new AuthRequest
            {
                Headers = new(Strings(row.GetProperty("headers")), StringComparer.OrdinalIgnoreCase),
                Cookies = Strings(row.GetProperty("cookies")),
            });
            Assert.Equal((name, row.GetProperty("subject").GetString()), (name, principal.SubjectId));
            Assert.Equal((name, row.GetProperty("tenant").GetString()), (name, principal.TenantId));
            Assert.Equal(
                (name, string.Join(',', row.GetProperty("roles").EnumerateArray().Select(r => r.GetString()))),
                (name, string.Join(',', principal.Roles.Sorted())));
        }
    }

    private static string Token(AuthConfig cfg, JsonElement claims)
    {
        // Written by hand so that each claim is on the wire exactly as recorded.
        var now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        var payload = new Dictionary<string, object?>
        {
            ["sub"] = "alice",
            ["iss"] = cfg.JwtIssuer,
            ["aud"] = cfg.JwtAudience,
            ["iat"] = now,
            ["exp"] = now + 600,
            [cfg.JwtRolesClaim] = new[] { "admin" },
        };
        foreach (var claim in claims.EnumerateObject())
        {
            payload[claim.Name] = claim.Value;
        }

        var signed = Base64UrlEncoder.Encode("""{"alg":"HS256","typ":"JWT"}""")
            + "." + Base64UrlEncoder.Encode(JsonSerializer.Serialize(payload));
        var key = new SymmetricSecurityKey(Encoding.UTF8.GetBytes(cfg.JwtPublicKeyPem!));
        return signed + "." + JwtTokenUtilities.CreateEncodedSignature(
            signed, new SigningCredentials(key, SecurityAlgorithms.HmacSha256));
    }

    [Fact]
    public async Task A_session_scoped_admin_is_admin_of_that_session_only()
    {
        var cfg = new AuthConfig
        {
            Mode = "jwt",
            JwtAlgorithms = ["HS256"],
            JwtPublicKeyPem = "0123456789abcdef0123456789abcdef", // pragma: allowlist secret
        };
        var provider = new LocalIdentityProvider(cfg);
        var authz = new AuthorizationService();
        foreach (var row in Rows("admin_session_scope", 14))
        {
            var name = Name(row);
            var token = Token(cfg, row.GetProperty("claims"));
            var principal = await provider.AuthenticateAsync(
                new AuthRequest { Headers = { ["authorization"] = "Bearer " + token } });
            var refused = row.GetProperty("refused").GetBoolean();
            var scope = row.GetProperty("scope").GetString();
            Assert.Equal((name, refused ? "anonymous" : "alice"), (name, principal.SubjectId));
            Assert.Equal((name, scope), (name, principal.AdminSessionScope));
            Assert.Equal((name, !refused && scope is null), (name, authz.IsAdmin(principal)));
            if (scope is not null)
            {
                var own = new SessionDefinition { SessionId = scope, Visibility = "private" };
                var other = new SessionDefinition { SessionId = "other", Visibility = "private" };
                Assert.Equal((name, "admin"), (name, authz.ResolveBrowserRole(principal, own)));
                Assert.Equal((name, false), (name, authz.CanReadSession(principal, other)));
            }
        }
    }

    private sealed class Answer(string body) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent(body) });
    }

    [Fact]
    public void Only_the_json_literal_true_allows_a_webhook_decision()
    {
        foreach (var row in Rows("webhook_allow", 12))
        {
            using var http = new HttpClient(new Answer(row.GetProperty("body").GetString()!));
            using var provider = new WebhookAuthorizationProvider("http://policy.invalid/", "", 2, http);
            Assert.Equal(
                (Name(row), row.GetProperty("allowed").GetBoolean()),
                (Name(row), provider.IsAdmin(new Principal { SubjectId = "alice", Roles = StringSet.Of("viewer") })));
        }
    }

    private sealed class SignedAnswer(JsonElement row) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var answer = new HttpResponseMessage((HttpStatusCode)row.GetProperty("status").GetInt32())
            {
                Content = new StringContent(row.GetProperty("body").GetString()!),
            };
            foreach (var header in row.GetProperty("headers").EnumerateObject())
            {
                answer.Headers.TryAddWithoutValidation(header.Name, header.Value.GetString());
            }

            return Task.FromResult(answer);
        }
    }

    [Fact]
    public void A_browser_role_comes_only_from_a_signed_webhook_answer()
    {
        var section = Golden.GetProperty("webhook_browser_role");
        var cases = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(10, cases.Count);
        foreach (var row in cases)
        {
            using var http = new HttpClient(new SignedAnswer(row));
            using var provider = new WebhookAuthorizationProvider(
                "http://policy.invalid/", row.GetProperty("secret").GetString() ?? "", 2, http)
            {
                Now = () => section.GetProperty("now").GetDouble(),
            };
            var role = provider.ResolveBrowserRole(
                new Principal { SubjectId = "alice", Roles = StringSet.Of("viewer") },
                new SessionDefinition { SessionId = "s1" });
            Assert.Equal((Name(row), row.GetProperty("role").GetString()), (Name(row), role));
        }
    }

    [Fact]
    public void A_signature_is_fresh_only_at_a_finite_instant()
    {
        var section = Golden.GetProperty("webhook_timestamps");
        var cases = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(14, cases.Count);
        foreach (var row in cases)
        {
            var timestamp = row.GetProperty("timestamp").GetString()!;
            var verifies = WebhookSigning.VerifyWebhookSignature(
                section.GetProperty("secret").GetString()!,
                Encoding.UTF8.GetBytes(section.GetProperty("body").GetString()!),
                row.GetProperty("signature").GetString(),
                timestamp,
                now: section.GetProperty("now").GetDouble());
            Assert.Equal((timestamp, row.GetProperty("verifies").GetBoolean()), (timestamp, verifies));
        }
    }
}
