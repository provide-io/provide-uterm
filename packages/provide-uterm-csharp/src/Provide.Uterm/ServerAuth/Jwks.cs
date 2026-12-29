//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// The signing keys an issuer publishes at <c>auth.jwt_jwks_url</c>. Port of Python's
/// <c>server/jwks.py</c>: fetched as every URL of an operator is, and again when they
/// are old or lack the key a token names, so that a key can be withdrawn and rotated.
/// </summary>
internal sealed class JwksClient(string url, EgressProxy? egressProxy = null, HttpClient? httpClient = null, IClock? clock = null)
{
    internal static readonly TimeSpan FetchTimeout = TimeSpan.FromSeconds(10);

    /// <summary>How long the set is believed, and so how long a withdrawn key still verifies.</summary>
    internal const double LifespanS = 300;

    /// <summary>How long after a fetch an unknown key id does not cause another: anyone can make up a key id.</summary>
    internal const double CooldownS = 30;

    /// <summary>How long a failed fetch stands, so that not every token waits out a timeout of its own.</summary>
    internal const double FailureBackoffS = 5;

    private readonly IClock _clock = clock ?? new RealClock();
    private readonly HttpClient _http = httpClient ?? new(PinnedHttp.CreateHandler(FetchTimeout, egressProxy));
    private readonly Lock _lock = new();
    private Task _turn = Task.CompletedTask;
    private volatile KeySet? _held;
    private double? _failedAt;

    private sealed record KeySet(Dictionary<string, SecurityKey> Keys, double FetchedAt);

    /// <summary>The key <paramref name="kid"/> names, fetching the set when it may have changed.</summary>
    /// <exception cref="SecurityTokenException">There is none, or it could not be fetched.</exception>
    public async Task<SecurityKey> KeyAsync(string kid, CancellationToken cancellationToken = default)
    {
        // A key that is held needs no turn: a slow issuer keeps nobody waiting whose key is known.
        if (Fresh() is { } held && held.Keys.TryGetValue(kid, out var known)) return known;
        Task<SecurityKey> turn;
        lock (_lock)
        {
            var before = _turn;
            _turn = turn = Task.Run(() => FindAsync(before, kid), CancellationToken.None);
        }

        // Who leaves stops waiting, and no more: their turn goes on, for whoever is behind them.
        return await turn.WaitAsync(cancellationToken).ConfigureAwait(false);
    }

    /// <summary>One turn: only one at a time asks the issuer, and the next sees what it answered.</summary>
    private async Task<SecurityKey> FindAsync(Task before, string kid)
    {
        await before.ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
        var set = Fresh() ?? await FetchAsync().ConfigureAwait(false);
        if (!set.Keys.ContainsKey(kid) && _clock.Monotonic() - set.FetchedAt >= CooldownS)
        {
            set = await FetchAsync().ConfigureAwait(false);
        }

        return set.Keys.GetValueOrDefault(kid)
            ?? throw new SecurityTokenException("the issuer publishes no signing key with the token's key id");
    }

    private KeySet? Fresh() => _held is { } held && _clock.Monotonic() - held.FetchedAt <= LifespanS ? held : null;

    /// <summary>Fetch the set, whoever asked for it: a caller that left early would otherwise fail it for all.</summary>
    private async Task<KeySet> FetchAsync()
    {
        if (_failedAt is { } failed && _clock.Monotonic() - failed < FailureBackoffS)
        {
            throw new SecurityTokenException("the signing keys could not be fetched a moment ago");
        }

        try
        {
            using var request = new HttpRequestMessage(HttpMethod.Get, url);
            var answer = await PinnedHttp.SendCheckedAsync(_http, request, egressProxy, FetchTimeout).ConfigureAwait(false);
            if (answer.Status != 200) throw new InvalidDataException($"HTTP {answer.Status}");
            var set = new KeySet(Read(answer.Body), _clock.Monotonic());
            _held = set;
            _failedAt = null;
            return set;
        }
        catch (Exception ex)
        {
            _failedAt = _clock.Monotonic();

            // Not chained: an error of the HTTP library may quote the whole URL.
            throw new SecurityTokenException(
                $"the signing keys could not be fetched: {(ex is TimeoutException ? "timed out" : ex.Message)}");
        }
    }

    /// <summary>The usable signing keys of a set, by key id. One that cannot be read leaves the others.</summary>
    private static Dictionary<string, SecurityKey> Read(byte[] document)
    {
        using var parsed = JsonDocument.Parse(document);
        var keys = new Dictionary<string, SecurityKey>(StringComparer.Ordinal);
        if (parsed.RootElement.ValueKind == JsonValueKind.Object
            && parsed.RootElement.TryGetProperty("keys", out var entries) && entries.ValueKind == JsonValueKind.Array)
        {
            foreach (var entry in entries.EnumerateArray())
            {
                try
                {
                    var jwk = entry.Deserialize<JwkKey>();
                    if (jwk is { Kid.Length: > 0, Use: null or "sig" } && FromJwk(jwk) is { } key)
                    {
                        key.KeyId = jwk.Kid;
                        keys.TryAdd(jwk.Kid, key);
                    }
                }
                catch (Exception)
                {
                    // Of no use here, as a kind of key this port does not know.
                }
            }
        }

        return keys.Count > 0 ? keys : throw new InvalidDataException("it holds no usable signing key");
    }

    /// <summary>
    /// The key a JWK holds, or null (or an error) for one of no use here. A symmetric key that
    /// spells a public key is of none: anybody can sign with it. Nor is one for the algorithm of
    /// another kind of key, nor, as in PyJWT, an Ed448 one that names no algorithm.
    /// </summary>
    private static SecurityKey? FromJwk(JwkKey k)
    {
        if (k.Alg is not null && !Algorithms(k.Kty).Contains(k.Alg))
        {
            return null;
        }

        switch (k.Kty)
        {
            case "RSA":
                return new RsaSecurityKey(RSA.Create(new RSAParameters
                {
                    Modulus = Base64UrlEncoder.DecodeBytes(k.N),
                    Exponent = Base64UrlEncoder.DecodeBytes(k.E),
                }));
            case "EC" when k is { Crv: "P-256" or "P-384" or "P-521", X: not null, Y: not null }:
                return JwtKeys.FromPoint(
                    k.Crv.Replace("P-", "nistp", StringComparison.Ordinal),
                    Base64UrlEncoder.DecodeBytes(k.X), Base64UrlEncoder.DecodeBytes(k.Y));
            case "EC" when k is { Crv: "secp256k1", X: not null, Y: not null }:
                return BouncyKey.Secp256K1(Base64UrlEncoder.DecodeBytes(k.X), Base64UrlEncoder.DecodeBytes(k.Y));
            case "OKP" when k is { Crv: "Ed25519", X: not null }:
                return BouncyKey.Ed25519(Base64UrlEncoder.DecodeBytes(k.X));
            case "OKP" when k is { Crv: "Ed448", X: not null, Alg: not null }:
                return BouncyKey.Ed448(Base64UrlEncoder.DecodeBytes(k.X));
            case "oct" when !string.IsNullOrEmpty(k.K):
                var secret = Base64UrlEncoder.DecodeBytes(k.K);
                return PublicKeyText.IsKey(Encoding.Latin1.GetString(secret)) ? null : JwtKeys.FromSecret(secret);
            default:
                return null;
        }
    }

    /// <summary>What a kind of key can sign.</summary>
    private static string[] Algorithms(string? kind) => kind switch
    {
        "RSA" => ["RS256", "RS384", "RS512", "PS256", "PS384", "PS512"],
        "EC" => ["ES256", "ES384", "ES512", BouncyKey.Es256K],
        "OKP" => [BouncyKey.EdDsa],
        "oct" => ["HS256", "HS384", "HS512"],
        _ => [],
    };

    /// <summary>Single JWK entry.</summary>
    private sealed class JwkKey
    {
        [JsonPropertyName("kty")]
        public string? Kty { get; set; }

        [JsonPropertyName("kid")]
        public string? Kid { get; set; }

        [JsonPropertyName("alg")]
        public string? Alg { get; set; }

        [JsonPropertyName("n")]
        public string? N { get; set; }

        [JsonPropertyName("e")]
        public string? E { get; set; }

        [JsonPropertyName("use")]
        public string? Use { get; set; }

        [JsonPropertyName("crv")]
        public string? Crv { get; set; }

        [JsonPropertyName("x")]
        public string? X { get; set; }

        [JsonPropertyName("y")]
        public string? Y { get; set; }

        [JsonPropertyName("k")]
        public string? K { get; set; }
    }
}
