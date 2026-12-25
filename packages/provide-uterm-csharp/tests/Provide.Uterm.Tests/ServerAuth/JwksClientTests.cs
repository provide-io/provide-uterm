//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// The issuer's published keys: fetched as every URL of an operator is, and again when
/// one may have been withdrawn or added.
/// </summary>
public sealed class JwksClientTests : IDisposable
{
    private const string Url = "https://192.0.2.1/jwks";

    private readonly Func<string, CancellationToken, Task<IPAddress[]>> _resolve = EgressGuard.ResolveHostAsync;
    private readonly Clock _clock = new();
    private readonly Issuer _issuer = new();

    public void Dispose() => EgressGuard.ResolveHostAsync = _resolve;

    private JwksClient Client() => new(Url, httpClient: new(_issuer), clock: _clock);

    private sealed class Clock : IClock
    {
        public double Now { get; set; } = 1000;

        public double Monotonic() => Now;

        public double Wall() => Now;

        public Task SleepAsync(double seconds, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    /// <summary>Publishes the keys it is given, and counts who asks.</summary>
    private sealed class Issuer : HttpMessageHandler
    {
        private static readonly string Modulus = Base64UrlEncoder.Encode(RSA.Create(2048).ExportParameters(false).Modulus!);

        public string[] Kids { get; set; } = ["k1"];

        public string? Raw { get; set; }

        public HttpStatusCode Status { get; set; } = HttpStatusCode.OK;

        public Dictionary<string, string> Headers { get; } = [];

        public Task? Hold { get; set; }

        public List<string> Requests { get; } = [];

        public static object Key(string kid) => new { kty = "RSA", n = Modulus, e = "AQAB", kid, use = "sig" };

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            Requests.Add($"{request.Method} {request.RequestUri}");
            if (Hold is not null) await Hold;
            var answer = new HttpResponseMessage(Status)
            {
                Content = new StringContent(Raw ?? JsonSerializer.Serialize(new { keys = Kids.Select(Key) })),
            };
            foreach (var (name, value) in Headers) answer.Headers.Add(name, value);
            return answer;
        }
    }

    /// <summary>The answer, or a failure where nobody would ever give one.</summary>
    private static Task<SecurityKey> KeyOf(JwksClient client, string kid) => client.KeyAsync(kid).WaitAsync(TimeSpan.FromSeconds(5));

    private static async Task<string> RefusalAsync(JwksClient client, string kid) =>
        (await Assert.ThrowsAsync<SecurityTokenException>(() => KeyOf(client, kid))).Message;

    private const string Unknown = "the issuer publishes no signing key with the token's key id";
    private const string Lately = "the signing keys could not be fetched a moment ago";

    [Fact]
    public async Task A_key_is_fetched_once_and_a_withdrawn_one_is_forgotten()
    {
        var client = Client();
        Assert.Equal("k1", (await KeyOf(client, "k1")).KeyId);
        _issuer.Kids = ["k2"];
        _clock.Now += JwksClient.LifespanS;
        await KeyOf(client, "k1");
        Assert.Single(_issuer.Requests);

        _clock.Now += 0.1;
        Assert.Equal(Unknown, await RefusalAsync(client, "k1"));
        Assert.Equal(2, _issuer.Requests.Count);
        await KeyOf(client, "k2");
        Assert.Equal(2, _issuer.Requests.Count);
    }

    [Fact]
    public async Task A_new_key_is_found_when_it_is_first_used()
    {
        var client = Client();
        await KeyOf(client, "k1");
        _issuer.Kids = ["k1", "k2"];
        _clock.Now += JwksClient.CooldownS;
        Assert.Equal("k2", (await KeyOf(client, "k2")).KeyId);
        Assert.Equal(2, _issuer.Requests.Count);
    }

    /// <summary>Anyone can make up a key id, so one costs the issuer nothing.</summary>
    [Fact]
    public async Task Made_up_key_ids_cause_one_fetch_in_a_while()
    {
        var client = Client();
        for (var i = 0; i < 50; i++) Assert.Equal(Unknown, await RefusalAsync(client, i % 2 == 0 ? $"made-up-{i}" : ""));
        Assert.Single(_issuer.Requests);

        _clock.Now += JwksClient.CooldownS - 0.1;
        await RefusalAsync(client, "made-up");
        Assert.Single(_issuer.Requests);

        _clock.Now += 0.1;
        for (var i = 0; i < 50; i++) await RefusalAsync(client, $"made-up-{i}");
        Assert.Equal(2, _issuer.Requests.Count);
    }

    [Fact]
    public async Task A_failure_stands_for_a_while_and_costs_nobody_whose_key_is_held()
    {
        var client = Client();
        _issuer.Status = HttpStatusCode.BadGateway;
        Assert.Equal("the signing keys could not be fetched: HTTP 502", await RefusalAsync(client, "k1"));
        for (var i = 0; i < 20; i++) Assert.Equal(Lately, await RefusalAsync(client, "k1"));
        _clock.Now += JwksClient.FailureBackoffS - 0.1;
        Assert.Equal(Lately, await RefusalAsync(client, "k1"));
        Assert.Single(_issuer.Requests);

        _issuer.Status = HttpStatusCode.OK;
        _clock.Now += 0.1;
        await KeyOf(client, "k1");

        // The set stands while its successor cannot be had, for as long as it would have.
        _issuer.Status = HttpStatusCode.BadGateway;
        _clock.Now += JwksClient.CooldownS;
        Assert.Equal("the signing keys could not be fetched: HTTP 502", await RefusalAsync(client, "k2"));
        Assert.Equal(Lately, await RefusalAsync(client, "k2"));
        await KeyOf(client, "k1");
        _clock.Now += JwksClient.LifespanS;
        Assert.Equal("the signing keys could not be fetched: HTTP 502", await RefusalAsync(client, "k1"));
        Assert.Equal(4, _issuer.Requests.Count);
    }

    [Fact]
    public async Task A_slow_issuer_keeps_only_those_waiting_whose_key_is_not_held()
    {
        var client = Client();
        await KeyOf(client, "k1");
        var hold = new TaskCompletionSource();
        _issuer.Hold = hold.Task;
        _issuer.Kids = ["k1", "k2"];
        _clock.Now += JwksClient.CooldownS;
        using var left = new CancellationTokenSource();
        var fetching = client.KeyAsync("k2", left.Token);
        var waiting = KeyOf(client, "k2");
        await left.CancelAsync();
        Assert.Equal("k1", (await KeyOf(client, "k1")).KeyId);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => client.KeyAsync("k2", left.Token));

        // Who asked first left, and the answer is there for the other all the same.
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => fetching);
        hold.SetResult();
        Assert.Equal("k2", (await waiting).KeyId);
        Assert.Equal(2, _issuer.Requests.Count);
    }

    [Fact]
    public async Task A_key_that_cannot_be_read_leaves_the_others()
    {
        _issuer.Raw = JsonSerializer.Serialize(new
        {
            keys = new[]
            {
                5, "x", new { kty = "RSA", kid = "a" }, new { kty = "RSA", kid = "a", n = "!!!", e = "AQAB" }, new { kty = "RSA", kid = "a", n = "AA", e = "AQAB" },
                new { kty = "RSA", kid = 7 }, new { kty = "RSA", kid = "a", n = "", e = "AQAB" }, new { kty = "oct", kid = "a", k = "" }, new { kty = "new", kid = "a" },
                new { kty = "EC", kid = "a", crv = "P-256", x = "AA", y = "AA" }, Issuer.Key(""), Issuer.Key("k1"), new { kty = "oct", kid = "k1", k = "AAAA" },
            },
        });
        var client = Client();
        Assert.IsType<RsaSecurityKey>(await KeyOf(client, "k1"));
        Assert.Equal(Unknown, await RefusalAsync(client, ""));
        Assert.Equal(Unknown, await RefusalAsync(client, "a"));
    }

    [Theory]
    [InlineData("P-256")]
    [InlineData("P-384")]
    [InlineData("P-521")]
    public async Task A_key_on_a_curve_verifies_what_it_signed(string curve)
    {
        using var signer = ECDsa.Create(ECCurve.CreateFromFriendlyName("nist" + curve.Replace("-", "", StringComparison.Ordinal)));
        var point = signer.ExportParameters(false).Q;
        _issuer.Raw = JsonSerializer.Serialize(new
        {
            keys = new[] { new { kty = "EC", kid = "e", crv = curve, x = Base64UrlEncoder.Encode(point.X), y = Base64UrlEncoder.Encode(point.Y) } },
        });
        var key = Assert.IsType<ECDsaSecurityKey>(await Client().KeyAsync("e"));
        Assert.True(key.ECDsa.VerifyData(Encoding.ASCII.GetBytes(curve), signer.SignData(Encoding.ASCII.GetBytes(curve), HashAlgorithmName.SHA256), HashAlgorithmName.SHA256));
    }

    [Theory]
    [InlineData("[]")]
    [InlineData("{}")]
    [InlineData("""{"keys": {}}""")]
    [InlineData("""{"keys": []}""")]
    public async Task A_set_without_a_key_is_a_failure(string document)
    {
        _issuer.Raw = document;
        Assert.Equal("the signing keys could not be fetched: it holds no usable signing key", await RefusalAsync(Client(), "k1"));
    }

    [Fact]
    public async Task The_recorded_answers_are_taken_as_python_takes_them()
    {
        var recorded = JsonDocument.Parse(await File.ReadAllTextAsync(TestData.PathTo("security_identity_golden.json"))).RootElement.GetProperty("jwks_fetch");
        var limits = recorded.GetProperty("limits");
        Assert.Equal(
            (limits.GetProperty("fetch_s").GetDouble(), limits.GetProperty("lifespan_s").GetDouble(),
                limits.GetProperty("unknown_key_cooldown_s").GetDouble(), limits.GetProperty("failure_backoff_s").GetDouble()),
            (JwksClient.FetchTimeout.TotalSeconds, JwksClient.LifespanS, JwksClient.CooldownS, JwksClient.FailureBackoffS));
        var resolved = recorded.GetProperty("resolved").EnumerateArray().Select(one => IPAddress.Parse(one.GetString()!)).ToArray();
        EgressGuard.ResolveHostAsync = (_, _) => Task.FromResult(resolved);
        var replayed = 0;
        foreach (var row in recorded.GetProperty("cases").EnumerateArray())
        {
            var issuer = new Issuer
            {
                Raw = row.GetProperty("body").GetString()!.PadRight(row.GetProperty("padded_to").GetInt32()),
                Status = (HttpStatusCode)row.GetProperty("status").GetInt32(),
            };
            foreach (var header in row.GetProperty("headers").EnumerateObject()) issuer.Headers[header.Name] = header.Value.GetString()!;
            string? key = null;
            try
            {
                key = (await new JwksClient(recorded.GetProperty("url").GetString()!, httpClient: new(issuer)).KeyAsync("k1")).KeyId;
            }
            catch (SecurityTokenException)
            {
            }

            Assert.Equal(
                (row.GetProperty("name").GetString(), row.GetProperty("key").GetString(), string.Join(' ', row.GetProperty("requests").EnumerateArray())),
                (row.GetProperty("name").GetString(), key, string.Join(' ', issuer.Requests)));
            replayed++;
        }

        Assert.Equal(15, replayed);
    }

    /// <summary>What the cache does over time, step by step.</summary>
    [Fact]
    public async Task The_recorded_timelines_go_as_in_python()
    {
        var recorded = JsonDocument.Parse(await File.ReadAllTextAsync(TestData.PathTo("security_identity_golden.json"))).RootElement.GetProperty("jwks_cache");
        Assert.Equal(6, recorded.GetArrayLength());
        foreach (var timeline in recorded.EnumerateArray())
        {
            var (clock, issuer) = (new Clock(), new Issuer());
            var client = new JwksClient(Url, httpClient: new(issuer), clock: clock);
            foreach (var step in timeline.GetProperty("steps").EnumerateArray())
            {
                clock.Now = 1000 + step.GetProperty("at").GetDouble();
                var published = step.GetProperty("published");
                issuer.Status = published.ValueKind == JsonValueKind.Null ? HttpStatusCode.ServiceUnavailable : HttpStatusCode.OK;
                if (published.ValueKind != JsonValueKind.Null) issuer.Kids = [.. published.EnumerateArray().Select(kid => kid.GetString()!)];
                var asked = issuer.Requests.Count;
                var found = false;
                try
                {
                    found = (await KeyOf(client, step.GetProperty("kid").GetString() ?? "")).KeyId == step.GetProperty("kid").GetString();
                }
                catch (SecurityTokenException)
                {
                }

                Assert.Equal(
                    (timeline.GetProperty("name").GetString(), step.ToString(), step.GetProperty("found").GetBoolean(), step.GetProperty("fetched").GetBoolean()),
                    (timeline.GetProperty("name").GetString(), step.ToString(), found, issuer.Requests.Count > asked));
            }
        }
    }

    /// <summary>The timeout covers all of it, an answer that comes a byte at a time included.</summary>
    [Fact]
    public async Task An_answer_that_does_not_end_is_given_up()
    {
        using var endless = new HttpClient(new Endless());
        using var request = new HttpRequestMessage(HttpMethod.Get, Url);
        await Assert.ThrowsAsync<TimeoutException>(() => PinnedHttp.SendCheckedAsync(endless, request, null, TimeSpan.FromMilliseconds(200)));

        _issuer.Hold = Task.FromException(new TimeoutException());
        Assert.Equal("the signing keys could not be fetched: timed out", await RefusalAsync(Client(), "k1"));
    }

    private sealed class Endless : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StreamContent(new Drip()) });

        private sealed class Drip : MemoryStream
        {
            public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
            {
                await Task.Delay(20, cancellationToken);
                return Encoding.ASCII.GetBytes(" ", buffer.Span);
            }
        }
    }

    [Fact]
    public async Task A_token_that_is_refused_is_told_of_without_its_words()
    {
        var told = new List<string>();
        var provider = new LocalIdentityProvider(new() { Mode = "jwt", JwtAlgorithms = ["RS256"] }) { Jwks = Client(), OnFailure = told.Add };
        async Task<string> SubjectAsync(string token) =>
            (await provider.AuthenticateAsync(new AuthRequest { Headers = new(StringComparer.OrdinalIgnoreCase) { ["Authorization"] = "Bearer " + token } })).SubjectId;

        var unknown = $"{Base64UrlEncoder.Encode("""{"alg":"RS256","kid":"evil\nkid"}""")}.{Base64UrlEncoder.Encode("{}")}.AA";
        Assert.Equal("anonymous", await SubjectAsync(unknown));
        Assert.Equal("anonymous", await SubjectAsync("evil.words"));
        Assert.Equal(["jwt_auth_failed error=" + Unknown, "jwt_auth_failed error=SecurityTokenMalformedException"], told);
    }
}
