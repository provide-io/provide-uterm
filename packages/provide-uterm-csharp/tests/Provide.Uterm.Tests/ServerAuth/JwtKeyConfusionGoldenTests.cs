//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.IdentityModel.Tokens.Jwt;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests.ServerAuth;

/// <summary>
/// Which key may verify which token, against the jwt_key_confusion and
/// jwks_key_confusion sections of testdata/security_identity_golden.json: every
/// pairing of a key, the allowed algorithms and a signature. A public key is no
/// secret, so a token signed with its text as an HMAC key is anybody's.
/// </summary>
public sealed class JwtKeyConfusionGoldenTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("security_identity_golden.json"))).RootElement;

    private static readonly DateTime When = DateTimeOffset.FromUnixTimeSeconds(
        Golden.GetProperty("jwt_key_confusion").GetProperty("now").GetInt64()).UtcDateTime;

    /// <summary>An address, which needs no name to be looked up, that nothing answers at.</summary>
    private const string IssuerKeys = "https://192.0.2.1/jwks";

    private static List<JsonElement> Cases(JsonElement section, int count)
    {
        var rows = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(count, rows.Count);
        return rows;
    }

    private static AuthConfig Auth(JsonElement row)
    {
        var auth = new AuthConfig { Mode = "jwt" };
        var algorithms = row.GetProperty("algorithms");
        if (algorithms.ValueKind != JsonValueKind.Null)
        {
            auth.JwtAlgorithms = algorithms.EnumerateArray().Select(a => a.GetString()!).ToList();
        }

        return auth;
    }

    private static async Task<string> Outcome(AuthConfig auth, JsonElement row, JwksClient? jwks = null)
    {
        var provider = new LocalIdentityProvider(auth) { UtcNow = () => When, Jwks = jwks };
        var principal = await provider.AuthenticateAsync(new AuthRequest
        {
            Headers = new(StringComparer.OrdinalIgnoreCase)
            {
                ["Authorization"] = "Bearer " + row.GetProperty("token").GetString(),
            },
        });
        return (principal.SubjectId, string.Join(',', principal.Roles.Sorted())) switch
        {
            ("mallory", "admin") => "accepted",
            ("anonymous", _) => "refused",
            var other => other.ToString(),
        };
    }

    private static string Startup(AuthConfig auth)
    {
        var config = UtermServerConfig.Default();
        config.Auth = auth;
        auth.WorkerBearerToken = "the worker's";
        try
        {
            ServerFactory.CreateFromConfig(config);
            return "accepted";
        }
        catch (ArgumentException e) when (e.Message.Contains("algorithm-confusion", StringComparison.Ordinal))
        {
            return "refused";
        }
    }

    [Fact]
    public async Task A_configured_key_verifies_only_what_its_owner_can_sign()
    {
        var section = Golden.GetProperty("jwt_key_confusion");
        var wrong = new List<string>();
        foreach (var row in Cases(section, 576))
        {
            var auth = Auth(row);
            auth.JwtPublicKeyPem = section.GetProperty("keys").GetProperty(row.GetProperty("key").GetString()!).GetString();
            var got = (await Outcome(auth, row), Startup(auth));
            if (got != (row.GetProperty("outcome").GetString()!, row.GetProperty("startup").GetString()!))
            {
                wrong.Add($"{row.GetProperty("key")} {string.Join('+', auth.JwtAlgorithms)} {row.GetProperty("signed")}: {got}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    [Fact]
    public async Task A_key_from_a_JWKS_verifies_only_its_own_kind_of_signature()
    {
        var section = Golden.GetProperty("jwks_key_confusion");
        var document = JsonSerializer.Serialize(new { keys = section.GetProperty("keys") });
        var jwks = new JwksClient(IssuerKeys, httpClient: new(new Document(document)));
        var wrong = new List<string>();
        foreach (var row in Cases(section, 60))
        {
            var auth = Auth(row);
            var got = await Outcome(auth, row, jwks);
            if (got != row.GetProperty("outcome").GetString())
            {
                wrong.Add($"{row.GetProperty("kid")} {string.Join('+', auth.JwtAlgorithms)} {row.GetProperty("signed")} with {row.GetProperty("with")}: {got}");
            }
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>The Edwards curves, secp256k1 and the curves .NET knows itself.</summary>
    [Fact]
    public async Task Every_kind_of_public_key_verifies_its_own_signatures()
    {
        var section = Golden.GetProperty("jwt_key_kinds");
        var wrong = new List<string>();
        foreach (var row in Cases(section, 48))
        {
            var auth = Auth(row);
            auth.JwtPublicKeyPem = section.GetProperty("pems").GetProperty(row.GetProperty("pem").GetString()!).GetString();
            var got = await Outcome(auth, row);
            if (got != row.GetProperty("outcome").GetString()) wrong.Add($"{row}: {got}");
        }

        var document = JsonSerializer.Serialize(new { keys = section.GetProperty("keys") });
        var jwks = new JwksClient(IssuerKeys, httpClient: new(new Document(document)));
        var published = section.GetProperty("jwks_cases").EnumerateArray().ToList();
        Assert.Equal(114, published.Count);
        foreach (var row in published)
        {
            var got = await Outcome(Auth(row), row, jwks);
            if (got != row.GetProperty("outcome").GetString()) wrong.Add($"{row}: {got}");
        }

        Assert.True(wrong.Count == 0, string.Join('\n', wrong));
    }

    /// <summary>A signature of the right kind and length counts only if the key's owner made it.</summary>
    [Fact]
    public async Task A_changed_token_is_refused_by_every_kind_of_key()
    {
        var section = Golden.GetProperty("jwt_key_kinds");
        foreach (var row in Cases(section, 48).Where(row => row.GetProperty("outcome").GetString() == "accepted"))
        {
            var auth = Auth(row);
            auth.JwtPublicKeyPem = section.GetProperty("pems").GetProperty(row.GetProperty("pem").GetString()!).GetString();
            var parts = row.GetProperty("token").GetString()!.Split('.');
            var claims = Encoding.UTF8.GetString(Base64UrlEncoder.DecodeBytes(parts[1])).Replace("mallory", "alice", StringComparison.Ordinal);
            string[] changed =
            [
                $"{parts[0]}.{Base64UrlEncoder.Encode(claims)}.{parts[2]}",
                $"{parts[0]}.{parts[1]}.{Base64UrlEncoder.Encode(Base64UrlEncoder.DecodeBytes(parts[2])[..^1])}",
                $"{parts[0]}.{parts[1]}.",
            ];
            foreach (var token in changed)
            {
                await Assert.ThrowsAnyAsync<SecurityTokenException>(() => Subject(auth, token));
            }
        }
    }

    /// <summary>What the token library may ask of any key.</summary>
    [Fact]
    public void A_key_that_BouncyCastle_verifies_with_is_a_public_one()
    {
        var pems = Golden.GetProperty("jwt_key_kinds").GetProperty("pems");
        foreach (var (name, algorithm, size) in new[] { ("Ed25519", "EdDSA", 256), ("Ed448", "EdDSA", 448), ("secp256k1", "ES256K", 256) })
        {
            var key = Assert.IsType<BouncyKey>(JwtKeys.FromText(pems.GetProperty(name).GetString()!));
            Assert.Equal((size, PrivateKeyStatus.DoesNotExist), (key.KeySize, key.PrivateKeyStatus));
#pragma warning disable CS0618 // The library still declares it.
            Assert.False(key.HasPrivateKey);
#pragma warning restore CS0618
            using var verifier = key.CryptoProviderFactory.CreateForVerifying(key, algorithm);
            Assert.False(verifier.Verify([1], new byte[64]));
            Assert.Throws<NotSupportedException>(() => verifier.Sign([1]));
            key.CryptoProviderFactory.ReleaseSignatureProvider(verifier);
        }
    }

    /// <summary>One without its coordinates, or for another kind's algorithm, leaves the others of use.</summary>
    [Fact]
    public async Task A_published_key_that_cannot_be_used_is_passed_over()
    {
        var section = Golden.GetProperty("jwt_key_kinds");
        var sound = section.GetProperty("keys").EnumerateArray().First(k => k.GetProperty("kid").GetString() == "secp256k1").GetRawText();
        var x = section.GetProperty("keys").EnumerateArray().First(k => k.GetProperty("kid").GetString() == "secp256k1").GetProperty("x").GetString();
        string[] unusable =
        [
            """{"kid":"1","kty":"EC","crv":"secp256k1"}""",
            $$"""{"kid":"2","kty":"EC","crv":"secp256k1","x":"{{x}}"}""",
            """{"kid":"3","kty":"OKP","crv":"Ed25519"}""",
            """{"kid":"4","kty":"OKP","crv":"Ed448","alg":"EdDSA"}""",
            """{"kid":"5","kty":"RSA","alg":"EdDSA","n":"AQAB","e":"AQAB"}""",
            """{"kid":"6","kty":"oct","alg":"RS256","k":"c2VjcmV0"}""",
            """{"kid":"7","kty":"other","alg":"RS256"}""",
        ];
        var jwks = new JwksClient(IssuerKeys, httpClient: new(new Document($$"""{"keys":[{{string.Join(',', unusable)}},{{sound}}]}""")));
        Assert.IsType<BouncyKey>(await jwks.KeyAsync("secp256k1"));
        for (var kid = 1; kid <= unusable.Length; kid++)
        {
            await Assert.ThrowsAsync<SecurityTokenException>(() => jwks.KeyAsync($"{kid}"));
        }
    }

    [Fact]
    public async Task An_OpenSSH_Edwards_key_verifies_its_owners_tokens()
    {
        var section = Golden.GetProperty("jwt_key_kinds");
        var row = Cases(section, 48).First(row => row.GetProperty("pem").GetString() == "Ed25519");
        var x = section.GetProperty("keys").EnumerateArray().First(k => k.GetProperty("kid").GetString() == "Ed25519").GetProperty("x").GetString()!;
        const string type = "ssh-ed25519";
        var auth = Auth(row);
        auth.JwtPublicKeyPem = OpenSsh(type, Encoding.UTF8.GetBytes(type), Base64UrlEncoder.DecodeBytes(x));
        Assert.Equal("mallory", await Subject(auth, row.GetProperty("token").GetString()!));

        auth.JwtPublicKeyPem = OpenSsh(type, Encoding.UTF8.GetBytes(type), Base64UrlEncoder.DecodeBytes(x)[1..]);
        var refused = await Assert.ThrowsAnyAsync<SecurityTokenException>(() => Subject(auth, row.GetProperty("token").GetString()!));
        Assert.Contains("as a public key", refused.Message, StringComparison.Ordinal);
    }

    [Fact]
    public void An_HMAC_beside_a_JWKS_is_refused_at_startup()
    {
        Assert.Equal("refused", Startup(new AuthConfig { Mode = " JWT ", JwtJwksUrl = "https://idp.invalid/jwks" }));
        Assert.Equal("accepted", Startup(new AuthConfig
        {
            Mode = "jwt", JwtJwksUrl = "https://idp.invalid/jwks", JwtAlgorithms = ["RS256"],
        }));
    }

    /// <summary>
    /// DER is read as DER: what only resembles a key is a secret, and a key is one
    /// however its base64 is written.
    /// </summary>
    [Theory]
    [InlineData("30 06 02 01 11 02 01 03", true)] // PKCS#1: modulus and exponent
    [InlineData("30 81 06 02 01 11 02 01 03", true)] // with a length in the long form
    [InlineData("30 0a 30 04 06 02 2a 03 03 02 00 01", true)] // SubjectPublicKeyInfo
    [InlineData("30 0c 30 00 30 04 06 02 2a 03 03 02 00 01", true)] // a certificate
    [InlineData("30 08 30 02 05 00 03 02 00 01", false)] // no algorithm
    [InlineData("30 0a 30 04 06 02 2a 03 03 02 00 01 00", false)] // more follows
    [InlineData("30 0a 30 04 06 02 2a 03 04 02 00 01", false)] // no bit string
    [InlineData("30 06 02 01 11 02 02 03", false)] // cut short
    [InlineData("30 ff 02 01 11 02 01 03", false)] // a length nothing could have
    [InlineData("31 06 02 01 11 02 01 03", false)] // no sequence
    [InlineData("30", false)]
    [InlineData("30 06 02 01 11 02 01 3f", true)]
    [InlineData("30 03 02 01 11", false)]
    [InlineData("", false)]
    public void A_key_without_its_PEM_header_is_a_public_key(string der, bool isKey)
    {
        var text = Convert.ToBase64String(Convert.FromHexString(der.Replace(" ", "", StringComparison.Ordinal)));
        string[] spellings = [text, text.TrimEnd('='), text.Replace('+', '-').Replace('/', '_'), $" {text[..(text.Length / 2)]}\r\n\t{text[(text.Length / 2)..]}\n"];
        Assert.All(spellings, spelling => Assert.Equal(isKey, PublicKeyText.IsKey(spelling)));
        Assert.False(PublicKeyText.IsKey(text + "!"));
        Assert.False(PublicKeyText.IsKey(text.TrimEnd('=') + new string('A', (5 - (text.TrimEnd('=').Length % 4)) % 4)));
    }

    private static readonly ECDsa EcKey = ECDsa.Create(ECCurve.NamedCurves.nistP256);

    private static AuthConfig EcAuth() => new() { Mode = "jwt", JwtAlgorithms = ["ES256"] };

    private static string EcToken(int notBefore = -60, int expires = 600)
    {
        var auth = EcAuth();
        return new JwtSecurityTokenHandler().WriteToken(new JwtSecurityToken(
            auth.JwtIssuer, auth.JwtAudience, [new("sub", "alice")], When.AddSeconds(notBefore), When.AddSeconds(expires),
            new SigningCredentials(new ECDsaSecurityKey(EcKey) { KeyId = "k1" }, SecurityAlgorithms.EcdsaSha256)));
    }

    private static async Task<string> Subject(AuthConfig auth, string token, JwksClient? jwks = null) =>
        (await new LocalIdentityProvider(auth) { UtcNow = () => When, Jwks = jwks }.PrincipalFromJwtTokenAsync(token)).SubjectId;

    private static string OpenSsh(string type, params byte[][] fields)
    {
        var blob = new List<byte>();
        foreach (var field in fields)
        {
            var length = new byte[4];
            BinaryPrimitives.WriteInt32BigEndian(length, field.Length);
            blob.AddRange(length);
            blob.AddRange(field);
        }

        return $"{type} {Convert.ToBase64String(blob.ToArray())} alice@example";
    }

    [Fact]
    public async Task An_OpenSSH_elliptic_curve_key_verifies_its_owners_tokens()
    {
        var q = EcKey.ExportParameters(false).Q;
        const string type = "ecdsa-sha2-nistp256";
        byte[] name = Encoding.UTF8.GetBytes(type), curve = Encoding.UTF8.GetBytes("nistp256"), point = [4, .. q.X!, .. q.Y!];

        var auth = EcAuth();
        auth.JwtPublicKeyPem = OpenSsh(type, name, curve, point);
        Assert.Equal("alice", await Subject(auth, EcToken()));

        string[] unreadable =
        [
            $"{type} ",
            $"{type} AAAA",
            $"{type} not-base64",
            $"{type} {Convert.ToBase64String([0, 0, 0, 9, 1])}",
            OpenSsh(type, name, curve),
            OpenSsh(type, Encoding.UTF8.GetBytes("ssh-rsa"), curve, point),
            OpenSsh(type, name, curve, []),
        ];
        foreach (var key in unreadable)
        {
            auth.JwtPublicKeyPem = key;
            var refused = await Assert.ThrowsAnyAsync<SecurityTokenException>(() => Subject(auth, EcToken()));
            Assert.Contains("as a public key", refused.Message, StringComparison.Ordinal);
        }
    }

    [Fact]
    public async Task An_elliptic_curve_key_from_a_JWKS_verifies_a_token_unless_it_is_for_encryption()
    {
        var q = EcKey.ExportParameters(false).Q;
        string Jwk(string use) => JsonSerializer.Serialize(new
        {
            keys = new[]
            {
                new { kid = "k1", kty = "EC", crv = "P-256", x = Base64UrlEncoder.Encode(q.X!), y = Base64UrlEncoder.Encode(q.Y!), use },
            },
        });
        var auth = EcAuth();
        Assert.Equal("alice", await Subject(auth, EcToken(), new JwksClient(IssuerKeys, httpClient: new(new Document(Jwk("sig"))))));
        await Assert.ThrowsAnyAsync<SecurityTokenException>(
            () => Subject(auth, EcToken(), new JwksClient(IssuerKeys, httpClient: new(new Document(Jwk("enc"))))));
    }

    /// <summary>A token holds from its nbf to its exp, with the clock skew at both ends.</summary>
    [Fact]
    public async Task A_token_holds_for_its_lifetime()
    {
        var auth = EcAuth();
        auth.JwtPublicKeyPem = EcKey.ExportSubjectPublicKeyInfoPem();
        auth.ClockSkewSeconds = 15;
        Assert.Equal("alice", await Subject(auth, EcToken(notBefore: 15)));
        Assert.Equal("alice", await Subject(auth, EcToken(expires: -14)));
        await Assert.ThrowsAnyAsync<SecurityTokenException>(() => Subject(auth, EcToken(notBefore: 16)));
        await Assert.ThrowsAnyAsync<SecurityTokenException>(() => Subject(auth, EcToken(expires: -15)));
    }

    /// <summary>The library writes no key of under 256 bits an HMAC, and nor may the padding.</summary>
    [Fact]
    public void A_short_secret_is_not_made_long()
    {
        Assert.Equal(31, JwtKeys.FromSecret(new byte[31]).Key.Length);
        Assert.Equal(64, JwtKeys.FromSecret(new byte[32]).Key.Length);
        Assert.Equal(65, JwtKeys.FromSecret(new byte[65]).Key.Length);
    }

    private sealed class Document(string json) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK)
            {
                Content = new StringContent(json, Encoding.UTF8, "application/json"),
            });
    }
}
