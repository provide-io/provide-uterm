//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.JsonWebTokens;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Hub;
using Provide.Uterm.Redaction;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;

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

    /// <summary>In a mode of its own a caller without a good key is nobody, and no error of the server.</summary>
    [Fact]
    public async Task A_mode_without_tokens_admits_keys_alone()
    {
        await using var server = await C100Server.StartAsync();
        var key = server.Deps.ApiKeys!.CreateForTenant("t1", "corpus", ["admin"]).RawKey;
        foreach (var row in Rows("auth_modes", 10))
        {
            server.Config.Auth.Mode = row.GetProperty("mode").GetString()!;
            using var http = server.Http();
            foreach (var (name, value) in Strings(row.GetProperty("headers")))
            {
                http.DefaultRequestHeaders.Add(name, value.Replace("{key}", key, StringComparison.Ordinal));
            }

            using var answer = await http.GetAsync("/api/sessions");
            Assert.Equal((row.ToString(), row.GetProperty("status").GetInt32()), (row.ToString(), (int)answer.StatusCode));
        }
    }

    [Fact]
    public void A_share_link_is_good_for_the_pages_wherever_they_are()
    {
        foreach (var row in Rows("share_paths", 55))
        {
            Assert.Equal(
                (row.ToString(), row.GetProperty("session").GetString()),
                (row.ToString(), UtermServer.ShareSession(row.GetProperty("path").GetString()!, row.GetProperty("app_path").GetString())));
        }
    }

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
            using var provider = new WebhookAuthorizationProvider("http://192.0.2.1/", "", 2, http);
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
                "http://192.0.2.1/", row.GetProperty("secret").GetString() ?? "", 2, http)
            {
                Now = () => section.GetProperty("now").GetDouble(),
            };
            var role = provider.ResolveBrowserRole(
                new Principal { SubjectId = "alice", Roles = StringSet.Of("viewer") },
                new SessionDefinition { SessionId = "s1" });
            Assert.Equal((Name(row), row.GetProperty("role").GetString()), (Name(row), role));
        }
    }

    /// <summary>
    /// The gates of the reference this port has. It has no behavioral audit, so
    /// the outcomes <c>behavioral</c> and <c>behavioral_fail_open</c> do not apply.
    /// </summary>
    [Fact]
    public async Task A_governance_gate_acts_only_on_a_signed_answer()
    {
        var section = Golden.GetProperty("governance_answers");
        var cases = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(7, cases.Count);
        var context = new PolicyContext { WorkerId = "w" };
        foreach (var row in cases)
        {
            using var http = new HttpClient(new SignedAnswer(row));
            using var webhook = new OperatorWebhook("http://192.0.2.1/", row.GetProperty("secret").GetString(), 2, http)
            {
                Now = () => section.GetProperty("now").GetDouble(),
            };
            var outcome = row.GetProperty("outcome");
            Assert.Equal(5, outcome.EnumerateObject().Count());
            Assert.Equal(
                (Name(row), outcome.GetProperty("input").GetString()),
                (Name(row), (await new WebhookPolicyGate(webhook).InterceptInputAsync("ls", context)).Action));
            Assert.Equal(
                (Name(row), outcome.GetProperty("fanout").GetString()),
                (Name(row), (await new WebhookFanoutPolicyGate(webhook).InterceptFanoutAsync("ls", context, "g")).Action));
            var rules = await new WebhookOutputPolicyGate(webhook).GetRedactionRulesAsync(context);
            var expected = outcome.GetProperty("output").ValueKind == JsonValueKind.String
                ? RedactionDefaults.DefaultRules()
                : outcome.GetProperty("output").EnumerateArray().Select(p => new RedactionRule(p.GetString()!));
            Assert.Equal(expected, rules);
        }
    }

    [Theory]
    [InlineData("{\"action\":\"hold\",\"request_id\":\"r\",\"timeout_s\":5,\"reason\":\"why\"}", "hold r 5 why", "hold r 5 why")]
    [InlineData("{\"action\":\"hold\",\"request_id\":null}", "hold  60 ", "hold  60 ")]
    [InlineData("{\"allow\":true}", "allow  60 ", "deny  60 ")]
    [InlineData("{\"allow\":1}", "deny  60 ", "deny  60 ")]
    [InlineData("{\"action\":\"permit\",\"allow\":true}", "deny  60 ", "deny  60 ")]
    [InlineData("{\"action\":1}", "deny  60 ", "deny  60 ")]
    [InlineData("{\"action\":\"allow\",\"timeout_s\":\"soon\"}", "deny  60 ", "deny  60 ")]
    [InlineData("{\"action\":\"allow\",\"reason\":3}", "deny  60 ", "deny  60 ")]
    [InlineData("[\"action\"]", "deny  60 ", "deny  60 ")]
    [InlineData("allow", "deny  60 ", "deny  60 ")]
    public async Task A_governance_answer_is_taken_only_if_it_is_well_formed(string body, string input, string fanout)
    {
        using var http = new HttpClient(new Answer(body));
        using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
        var context = new PolicyContext { WorkerId = "w" };
        static string Show(PolicyDecision d) => $"{d.Action} {d.RequestId} {d.TimeoutS} {d.Reason}";
        Assert.Equal(input, Show(await new WebhookPolicyGate(webhook).InterceptInputAsync("ls", context)));
        Assert.Equal(fanout, Show(await new WebhookFanoutPolicyGate(webhook).InterceptFanoutAsync("ls", context, null)));
    }

    [Theory]
    [InlineData("{}", null)]
    [InlineData("{\"rules\":[{\"pattern\":\"a\",\"replacement\":\"b\"},{\"pattern\":\"c\"}]}", "a>b c>[REDACTED]")]
    [InlineData("{\"rules\":null}", null)]
    [InlineData("{\"rules\":[\"a\"]}", null)]
    [InlineData("{\"rules\":[{\"pattern\":1}]}", null)]
    [InlineData("{\"rules\":[{\"pattern\":\"a\",\"replacement\":null}]}", null)]
    public async Task Redaction_rules_nobody_can_read_leave_the_built_in_ones(string body, string? expected)
    {
        using var http = new HttpClient(new Answer(body));
        using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
        var rules = await new WebhookOutputPolicyGate(webhook).GetRedactionRulesAsync(new PolicyContext { WorkerId = "w" });
        static string Show(IEnumerable<RedactionRule> all) => string.Join(' ', all.Select(r => $"{r.Pattern}>{r.Replacement}"));
        Assert.Equal(expected ?? Show(RedactionDefaults.DefaultRules()), Show(rules));
    }

    private sealed class Listens(List<string> heard) : HttpMessageHandler
    {
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            heard.Add(await request.Content!.ReadAsStringAsync(ct));
            return new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("{}") };
        }
    }

    [Fact]
    public async Task What_the_policy_engine_is_asked_holds_no_secret()
    {
        const string key = "AKIAIOSFODNN7EXAMPLE"; // pragma: allowlist secret
        var heard = new List<string>();
        using var http = new HttpClient(new Listens(heard));
        using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
        var context = new PolicyContext
        {
            WorkerId = "w", ClientId = "alice", TenantId = "acme", Role = "admin", Action = "input",
            Metadata = new Dictionary<string, object?> { ["principal"] = new { subject_id = "alice" } },
        };
        await new WebhookPolicyGate(webhook).InterceptInputAsync("echo " + key, context);
        await new WebhookFanoutPolicyGate(webhook).InterceptFanoutAsync("echo " + key, context, "g");
        await new WebhookOutputPolicyGate(webhook).GetRedactionRulesAsync(context);
        const string who = "{\"worker_id\":\"w\",\"client_id\":\"alice\",\"tenant_id\":\"acme\",\"session_tenant_id\":null,\"role\":\"admin\",\"metadata\":{\"principal\":{\"subject_id\":\"alice\"}},";
        Assert.Equal(
            [
                who + "\"action\":\"input\",\"data\":\"echo [AWS_ACCESS_KEY_REDACTED]\"}",
                who + "\"command\":\"echo [AWS_ACCESS_KEY_REDACTED]\",\"group_id\":\"g\"}",
                who + "\"action\":\"get_redaction_rules\"}",
            ],
            heard);
    }

    private sealed class DelayedRules : HttpMessageHandler
    {
        public int Requests;
        public readonly TaskCompletionSource Ready = new(TaskCreationOptions.RunContinuationsAsynchronously);

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken ct)
        {
            var count = Interlocked.Increment(ref Requests);
            await Ready.Task.WaitAsync(ct);
            return count == 1 ? new HttpResponseMessage(HttpStatusCode.ServiceUnavailable)
                : new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("""{"rules":[]}""") };
        }
    }

    [Fact]
    public async Task Output_answers_include_failures_and_expire_per_complete_question()
    {
        using var handler = new DelayedRules();
        using var http = new HttpClient(handler);
        using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
        long now = 0;
        var gate = new WebhookOutputPolicyGate(webhook) { Milliseconds = () => now };
        var reader = new PolicyContext { WorkerId = "w", TenantId = "a" };
        var first = gate.GetRedactionRulesAsync(reader);
        var second = gate.GetRedactionRulesAsync(reader);
        handler.Ready.SetResult();
        Assert.NotEmpty(await first);
        Assert.NotEmpty(await second);
        Assert.NotEmpty(await gate.GetRedactionRulesAsync(reader));
        Assert.Equal(1, handler.Requests);
        Assert.Empty(await gate.GetRedactionRulesAsync(new PolicyContext { WorkerId = "w", TenantId = "b" }));
        Assert.Empty(await gate.GetRedactionRulesAsync(new PolicyContext
            { WorkerId = "w", TenantId = "a", Metadata = new Dictionary<string, object?> { ["n"] = 1 } }));
        Assert.Equal(3, handler.Requests);
        now = 1000;
        Assert.Empty(await gate.GetRedactionRulesAsync(reader));
        Assert.Empty(await gate.GetRedactionRulesAsync(reader));
        Assert.Equal(4, handler.Requests);
    }

    [Fact]
    public async Task A_full_output_cache_protects_inflight_requests_then_reuses_a_completed_slot()
    {
        using var handler = new DelayedRules();
        using var http = new HttpClient(handler);
        using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
        var gate = new WebhookOutputPolicyGate(webhook) { Milliseconds = () => 0 };
        var pending = Enumerable.Range(0, 256)
            .Select(i => gate.GetRedactionRulesAsync(new PolicyContext { WorkerId = $"worker-{i}" }))
            .ToArray();
        var next = new PolicyContext { WorkerId = "next" };
        try
        {
            Assert.NotEmpty(await gate.GetRedactionRulesAsync(next));
            Assert.Equal(256, handler.Requests);
        }
        finally
        {
            handler.Ready.SetResult();
            await Task.WhenAll(pending);
        }
        Assert.Empty(await gate.GetRedactionRulesAsync(next));
        Assert.Equal(257, handler.Requests);
    }

    [Fact]
    public async Task Output_policy_corpus()
    {
        var directory = Path.GetDirectoryName(ServerConfigNestedKeyTests.LocateGolden())!;
        using var document = JsonDocument.Parse(File.ReadAllText(Path.Combine(directory, "output_policy.json")));
        var corpus = document.RootElement;
        var cfg = UtermServerConfig.Default();
        cfg.Governance.OutputPolicy = "default";
        var gate = ServerFactory.CreateFromConfig(cfg).Server.HubForTests.OutputPolicyGate;
        var defaults = Assert.IsType<DefaultRulesOutputPolicyGate>(gate);
        var local = await defaults.GetRedactionRulesAsync(new PolicyContext { WorkerId = "w" });
        Assert.Equal(corpus.GetProperty("default").GetString(),
            new StreamRedactor(local).Redact(corpus.GetProperty("sample").GetString()!));
        cfg.Governance.OutputPolicy = "unknown";
        Assert.Throws<ArgumentException>(() => ServerFactory.CreateFromConfig(cfg));
        cfg.Governance.OutputPolicy = "webhook";
        cfg.Governance.OutputPolicyWebhookUrl = "https://policy.example/output";
        Assert.IsType<WebhookOutputPolicyGate>(ServerFactory.CreateFromConfig(cfg).Server.HubForTests.OutputPolicyGate);
        foreach (var item in corpus.GetProperty("answers").EnumerateArray())
        {
            using var http = new HttpClient(new Answer(item.GetProperty("answer").GetRawText()));
            using var webhook = new OperatorWebhook("http://192.0.2.1/", httpClient: http);
            var rules = await new WebhookOutputPolicyGate(webhook).GetRedactionRulesAsync(new PolicyContext { WorkerId = "w" });
            var expected = item.TryGetProperty("text", out var text) ? text : corpus.GetProperty("default");
            Assert.Equal(expected.GetString(), new StreamRedactor(rules).Redact(corpus.GetProperty("sample").GetString()!));
        }
    }

    [Fact]
    public void A_configured_policy_engine_judges_input()
    {
        var cfg = UtermServerConfig.Default();
        Assert.True(ServerFactory.CreateFromConfig(cfg).Server.HubForTests.IsNoOpPolicyGate);
        cfg.Governance.PolicyWebhookUrl = "http://192.0.2.1/policy";
        Assert.IsType<WebhookPolicyGate>(ServerFactory.CreateFromConfig(cfg).Server.HubForTests.PolicyGate);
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
