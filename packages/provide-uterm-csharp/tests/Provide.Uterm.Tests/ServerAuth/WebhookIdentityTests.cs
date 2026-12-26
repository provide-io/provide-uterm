//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary><c>auth.identity_provider = "webhook"</c>: an external service says who the caller is.</summary>
public sealed class WebhookIdentityTests
{
    private const string Secret = "identity-provider-secret-of-enough-length"; // pragma: allowlist secret

    /// <summary>The service. Without a change its answers are signed and name alice an operator.</summary>
    private sealed class Service : IAsyncDisposable
    {
        private readonly WebApplication _app;

        private Service(WebApplication app) => _app = app;

        public Dictionary<string, object?> Answer { get; } = new() { ["subject_id"] = "alice", ["roles"] = new[] { "operator" } };

        /// <summary>The body itself, instead of <see cref="Answer"/>.</summary>
        public string? Raw { get; set; }

        /// <summary>What to change of the answer once it is signed.</summary>
        public Func<HttpContext, Task<bool>> Spoil { get; set; } = _ => Task.FromResult(false);

        public bool EchoNonce { get; set; }

        public List<(JsonElement Body, string Nonce, bool Signed)> Questions { get; } = [];

        public string Url =>
            _app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.Single() + "/who?key=hunter2";

        public static async Task<Service> StartAsync()
        {
            var builder = WebApplication.CreateSlimBuilder();
            builder.Logging.ClearProviders();
            builder.WebHost.UseUrls($"http://{IPAddress.Loopback}:0");
            var service = new Service(builder.Build());
            service._app.MapPost("/who", service.AnswerAsync);
            await service._app.StartAsync();
            return service;
        }

        private async Task AnswerAsync(HttpContext context)
        {
            using var buffer = new MemoryStream();
            await context.Request.Body.CopyToAsync(buffer);
            var headers = context.Request.Headers;
            var nonce = headers["X-Uterm-Nonce"].ToString();
            Questions.Add((
                JsonDocument.Parse(buffer.ToArray()).RootElement.Clone(),
                nonce,
                WebhookSigning.VerifyWebhookSignature(Secret, buffer.ToArray(), headers["X-Uterm-Signature"], headers["X-Uterm-Timestamp"])));
            if (EchoNonce)
            {
                Answer["nonce"] = nonce;
            }

            var answer = Encoding.UTF8.GetBytes(Raw ?? JsonSerializer.Serialize(Answer));
            Sign(context, answer, WebhookSigning.WallClock());
            if (!await Spoil(context))
            {
                await context.Response.Body.WriteAsync(answer);
            }
        }

        public static void Sign(HttpContext context, byte[] answer, double now)
        {
            var timestamp = WebhookSigning.FormatTimestamp(now);
            context.Response.Headers["X-Uterm-Timestamp"] = timestamp;
            context.Response.Headers["X-Uterm-Signature"] = WebhookSigning.BuildWebhookSignature(Secret, answer, timestamp);
        }

        public ValueTask DisposeAsync() => _app.DisposeAsync();
    }

    private static AuthConfig Asking(Service service) => new()
    {
        Mode = "jwt",
        IdentityProvider = "webhook",
        WebhookIdpUrl = service.Url,
        WebhookIdpSecret = Secret,
        WebhookIdpTimeoutS = 10,
    };

    private static readonly AuthRequest Somebody = new() { Headers = new() { ["Authorization"] = "Bearer theirs" } };

    private static async Task<(Principal Who, string Said)> AskAsync(AuthConfig auth, AuthRequest? request = null)
    {
        var said = new StringWriter();
        using var provider = new WebhookIdentityProvider(auth) { OnFailure = said.Write };
        return (await provider.AuthenticateAsync(request ?? Somebody), said.ToString());
    }

    [Fact]
    public async Task A_server_lets_in_whom_the_service_names_and_nobody_by_a_token_of_its_own()
    {
        await using var service = await Service.StartAsync();
        var config = UtermServerConfig.Default();
        var own = DevIdp.Setup(config.Auth);
        config.Auth.IdentityProvider = "webhook";
        config.Auth.WebhookIdpUrl = service.Url;
        config.Auth.WebhookIdpSecret = Secret;
        config.Auth.WebhookIdpTimeoutS = 10;
        var (server, _) = ServerFactory.CreateFromConfig(config);
        await using (server)
        {
            server.Build([$"http://{IPAddress.Loopback}:0"]);
            await server.StartAsync();
            using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
            http.DefaultRequestHeaders.Add("Authorization", "Bearer " + own);

            async Task<HttpStatusCode> StatusAsync(string path)
            {
                using var answer = await http.GetAsync(path);
                return answer.StatusCode;
            }

            Assert.Equal(HttpStatusCode.OK, await StatusAsync("/api/sessions"));
            Assert.Single(service.Questions);
            Assert.Equal(HttpStatusCode.Forbidden, await StatusAsync("/api/keys"));

            // Signing in is refused before the upgrade.
            service.Raw = "{}";
            Assert.Equal(HttpStatusCode.Unauthorized, await StatusAsync("/api/sessions"));
            using var socket = new ClientWebSocket();
            var url = new UriBuilder(server.BaseAddress!) { Scheme = "ws", Path = "/ws/browser/provide-shell/term" }.Uri;
            var refused = await Assert.ThrowsAsync<WebSocketException>(() => socket.ConnectAsync(url, CancellationToken.None));
            Assert.Contains("401", refused.Message, StringComparison.Ordinal);
        }
    }

    [Fact]
    public async Task The_service_is_shown_the_credentials_of_a_request_and_nothing_else()
    {
        await using var service = await Service.StartAsync();
        var auth = Asking(service);
        auth.PrincipalHeader = "X-Who";
        auth.WebhookIdpForwardHeaders = ["X-Team"];
        auth.WebhookIdpForwardCookies = ["sso"];
        var request = new AuthRequest
        {
            Headers = new(StringComparer.OrdinalIgnoreCase)
            {
                ["Authorization"] = "Bearer t", ["X-API-Key"] = "k", ["x-who"] = "alice", ["X-Uterm-Role"] = "admin",
                ["x-team"] = "blue", ["Cookie"] = "all", ["User-Agent"] = "browser",
            },
            Cookies = new() { ["uterm_token"] = "t", ["uterm_principal"] = "p", ["uterm_role"] = "r", ["sso"] = "s", ["SSO"] = "no", ["theme"] = "dark" },
        };
        Assert.Equal("", (await AskAsync(auth, request)).Said);
        await AskAsync(auth, request);

        var (body, nonce, signed) = service.Questions[0];
        Assert.True(signed);
        Assert.Equal(24, nonce.Length);
        Assert.NotEqual(nonce, service.Questions[1].Nonce);
        var expected = JsonSerializer.SerializeToElement(new Dictionary<string, object>
        {
            ["headers"] = new Dictionary<string, string>
            {
                ["authorization"] = "Bearer t", ["x-api-key"] = "k", ["x-who"] = "alice", ["x-uterm-role"] = "admin", ["x-team"] = "blue",
            },
            ["cookies"] = new Dictionary<string, string> { ["uterm_token"] = "t", ["uterm_principal"] = "p", ["uterm_role"] = "r", ["sso"] = "s" },
            ["action"] = "resolve_principal",
            ["nonce"] = nonce,
        });
        Assert.True(JsonElement.DeepEquals(expected, body), body.ToString());
    }

    [Fact]
    public async Task An_answer_becomes_a_principal_with_roles_that_exist()
    {
        await using var service = await Service.StartAsync();
        service.EchoNonce = true;
        service.Answer["roles"] = new[] { " Operator ", "root" };
        service.Answer["scopes"] = new[] { "session.read" };
        service.Answer["claims"] = new { team = "blue", iat = 5 };
        service.Answer["display_name"] = "Alice";
        var auth = Asking(service);
        auth.WebhookIdpRequireResponseNonce = true;
        var (who, said) = await AskAsync(auth);
        Assert.Equal(("alice", "Alice", ""), (who.SubjectId, who.DisplayName, said));
        Assert.Equal(["operator"], who.Roles);
        Assert.Equal(["session.read"], who.Scopes);
        Assert.Equal("blue", who.Claims["team"]);

        service.Raw = """{"subject_id":"bob"}""";
        auth.WebhookIdpRequireResponseNonce = false;
        (who, _) = await AskAsync(auth);
        Assert.Equal(("bob", null), (who.SubjectId, who.DisplayName));
        Assert.Equal(["viewer"], who.Roles);
        Assert.Empty(who.Scopes);
        Assert.Empty(who.Claims);
    }

    [Theory]
    [InlineData("""{"roles":["admin"]}""", "subject_id must be a name")]
    [InlineData("""{"subject_id":null}""", "subject_id must be a name")]
    [InlineData("""{"subject_id":7}""", "")]
    [InlineData("""{"subject_id":"alice","roles":"admin"}""", "")]
    [InlineData("""{"subject_id":"alice","claims":[]}""", "")]
    [InlineData("""{"subject_id":"alice","nonce":"another"}""", "nonce missing or mismatched")]
    [InlineData("[]", "")]
    [InlineData("alice", "")]
    public async Task An_answer_that_names_nobody_signs_nobody_in(string answer, string error)
    {
        await using var service = await Service.StartAsync();
        service.Raw = answer;
        var (who, said) = await AskAsync(Asking(service));
        Assert.Equal("anonymous", who.SubjectId);
        Assert.Equal(["viewer"], who.Roles);
        Assert.StartsWith($"webhook_auth_failed url={service.Url.Replace("key=hunter2", "***", StringComparison.Ordinal)} error=", said, StringComparison.Ordinal);
        Assert.Contains(error, said, StringComparison.Ordinal);
        Assert.DoesNotContain("hunter2", said, StringComparison.Ordinal);
    }

    [Theory]
    [InlineData(64, "alice")]
    [InlineData(65, "anonymous")]
    [InlineData(5000, "anonymous")]
    [InlineData(30000, "anonymous")]
    public async Task An_answer_is_read_as_deep_as_it_may_nest(int levels, string who)
    {
        await using var service = await Service.StartAsync();
        service.Raw = Server.JsonNestingTests.Object(levels, fields: """ "subject_id":"alice", """);
        Assert.Equal(who, (await AskAsync(Asking(service))).Who.SubjectId);
    }

    private const string BadSignature = "webhook IdP response signature verification failed";

    public static TheoryData<string, string> Forgeries => new()
    {
        { "unsigned", BadSignature }, { "changed", BadSignature }, { "stale", BadSignature },
        { "status", "HTTP 503" }, { "redirect", "HTTP 302" }, { "huge", "" }, { "nonce", "nonce missing or mismatched" },
    };

    [Theory]
    [MemberData(nameof(Forgeries))]
    public async Task An_answer_that_does_not_prove_itself_is_refused(string kind, string error)
    {
        await using var service = await Service.StartAsync();
        var auth = Asking(service);
        auth.WebhookIdpRequireResponseNonce = kind == "nonce";
        service.Spoil = async context =>
        {
            switch (kind)
            {
                case "unsigned": context.Response.Headers.Remove("X-Uterm-Signature"); return false;
                case "changed": await context.Response.WriteAsync("""{"subject_id":"alice","roles":["admin"]}"""); return true;
                case "stale": Service.Sign(context, JsonSerializer.SerializeToUtf8Bytes(service.Answer), WebhookSigning.WallClock() - 301); return false;
                case "status": context.Response.StatusCode = 503; return false;
                case "redirect": context.Response.Redirect(service.Url); return true;
                case "huge": await context.Response.WriteAsync(new string(' ', (1 << 20) + 1)); return true;
                default: return false;
            }
        };
        var (who, said) = await AskAsync(auth);
        Assert.Equal("anonymous", who.SubjectId);
        Assert.Contains(error, said, StringComparison.Ordinal);
        Assert.Single(service.Questions);
    }

    [Fact]
    public async Task An_unsigned_answer_counts_where_the_operator_allows_it()
    {
        await using var service = await Service.StartAsync();
        service.Spoil = context =>
        {
            context.Response.Headers.Remove("X-Uterm-Signature");
            return Task.FromResult(false);
        };
        var auth = Asking(service);
        auth.WebhookIdpRequireSignedResponse = false;
        auth.WebhookIdpSecret = null;
        using var provider = new WebhookIdentityProvider(auth);
        Assert.Equal("alice", (await provider.AuthenticateAsync(Somebody)).SubjectId);
        Assert.Equal("alice", (await provider.AuthenticateAsync(Somebody)).SubjectId);
        Assert.False(service.Questions[0].Signed);
    }

    /// <summary>One answer, however its signature is spelled, is good for one request.</summary>
    [Fact]
    public async Task An_answer_given_before_is_refused()
    {
        await using var service = await Service.StartAsync();
        (string Signature, string Timestamp)? first = null;
        string[] spellings = ["sha256={0}", "sha256={0}", "{0}", "SHA256={0}", " sha256= {0} "];
        service.Spoil = context =>
        {
            var headers = context.Response.Headers;
            first ??= (headers["X-Uterm-Signature"].ToString()["sha256=".Length..], headers["X-Uterm-Timestamp"].ToString());
            headers["X-Uterm-Signature"] = string.Format(null, spellings[service.Questions.Count - 1], first.Value.Signature);
            headers["X-Uterm-Timestamp"] = first.Value.Timestamp;
            return Task.FromResult(false);
        };
        var said = new List<string>();
        using var provider = new WebhookIdentityProvider(Asking(service)) { OnFailure = said.Add };
        Assert.Equal("alice", (await provider.AuthenticateAsync(Somebody)).SubjectId);
        for (var replay = 1; replay < spellings.Length; replay++)
        {
            Assert.Equal("anonymous", (await provider.AuthenticateAsync(Somebody)).SubjectId);
            Assert.Contains("webhook IdP response replay detected", said[^1], StringComparison.Ordinal);
        }
    }

    /// <summary>A clock that is ahead signs an answer that stays good for twice the freshness window.</summary>
    [Fact]
    public async Task An_answer_signs_somebody_in_once()
    {
        foreach (var row in Rows("webhookanswers_golden.json", "idp_replay", 10))
        {
            await using var service = await Service.StartAsync();
            var step = default(JsonElement);
            service.Spoil = context =>
            {
                context.Response.Headers["X-Uterm-Signature"] = Text(step, "signature");
                context.Response.Headers["X-Uterm-Timestamp"] = Text(step, "timestamp");
                return Task.FromResult(false);
            };
            var auth = Asking(service);
            auth.WebhookIdpSecret = CorpusSecret;
            using var provider = new WebhookIdentityProvider(auth) { Now = () => step.GetProperty("at").GetDouble() };
            foreach (var next in row.GetProperty("steps").EnumerateArray())
            {
                step = next;
                service.Raw = Text(step, "body");
                var who = await provider.AuthenticateAsync(Somebody);
                Assert.Equal((Text(row, "name"), Text(step, "subject") ?? "anonymous"), (Text(row, "name"), who.SubjectId));
            }
        }
    }

    /// <summary>A narrowing of rights that cannot be read is no narrowing: such an answer makes the caller nobody.</summary>
    [Fact]
    public async Task An_answer_is_taken_for_what_it_says_or_not_at_all()
    {
        await using var service = await Service.StartAsync();
        foreach (var row in Rows("webhookanswers_golden.json", "idp_principal", 62))
        {
            service.Raw = row.GetProperty("answer").GetRawText();
            var auth = Asking(service);
            var (who, said) = await AskAsync(auth);
            var expected = row.GetProperty("principal");
            var nobody = expected.ValueKind == JsonValueKind.Null;
            Assert.Equal((service.Raw, nobody), (service.Raw, said.Length > 0));
            var got = new
            {
                claims = who.Claims,
                display_name = who.DisplayName,
                roles = who.Roles.Order(StringComparer.Ordinal),
                scopes = who.Scopes.Order(StringComparer.Ordinal),
                subject_id = who.SubjectId,
                tenant_id = who.TenantId,
            };
            if (nobody) Assert.Equal((service.Raw, "anonymous"), (service.Raw, who.SubjectId));
            else Assert.Equal((service.Raw, JsonSerializer.Serialize(expected)), (service.Raw, JsonSerializer.Serialize(got)));
        }
    }

    private static string CorpusSecret => Golden("webhookanswers_golden.json", "secret").GetString()!;

    /// <summary>What an unsigned answer calls its signature proves nothing, so it does not count as a replay either.</summary>
    [Fact]
    public async Task A_signature_nobody_asked_for_is_not_looked_at()
    {
        await using var service = await Service.StartAsync();
        service.Spoil = context =>
        {
            context.Response.Headers["X-Uterm-Signature"] = "the same each time";
            return Task.FromResult(false);
        };
        var auth = Asking(service);
        auth.WebhookIdpRequireSignedResponse = false;
        using var provider = new WebhookIdentityProvider(auth);
        Assert.Equal("alice", (await provider.AuthenticateAsync(Somebody)).SubjectId);
        Assert.Equal("alice", (await provider.AuthenticateAsync(Somebody)).SubjectId);
    }

    [Fact]
    public void Signatures_are_remembered_for_as_long_as_they_are_fresh_and_never_without_limit()
    {
        var seen = new WebhookIdentityProvider.SeenSignatures(windowS: 10, most: 2);
        Assert.False(seen.Contains("a", 0));
        Assert.True(seen.Contains("a", 10));
        Assert.False(seen.Contains("a", 10.5));
        Assert.False(seen.Contains("b", 11));
        Assert.True(seen.Contains("a", 11));
        Assert.False(seen.Contains("c", 11));
        Assert.True(seen.Contains("b", 11));
        Assert.False(seen.Contains("a", 11));
    }

    [Fact]
    public async Task A_service_at_a_metadata_address_is_not_asked()
    {
        var auth = new AuthConfig { WebhookIdpUrl = "http://169.254.169.254/who", WebhookIdpRequireSignedResponse = false };
        var (who, said) = await AskAsync(auth);
        Assert.Equal("anonymous", who.SubjectId);
        Assert.Contains("resolves to a blocked metadata address", said, StringComparison.Ordinal);
    }
}
