//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using Microsoft.IdentityModel.Tokens;
using Provide.Uterm.Screen;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// The key that <see cref="AuthConfig.JwtPublicKeyPem"/> spells: a public key, or
/// else a shared secret. What kind of key it is settles which signatures it can
/// verify, so the text of a public key, which anybody may know, never keys an HMAC.
/// </summary>
internal static class JwtKeys
{
    private static readonly string[] HmacAlgorithms = ["HS256", "HS384", "HS512"];

    /// <summary>
    /// Refuse a config that lists an HMAC beside another algorithm, a public key or
    /// a JWKS URL. Port of <c>_validate_no_jwt_algorithm_confusion</c>.
    /// </summary>
    internal static void RefuseAlgorithmConfusion(AuthConfig auth)
    {
        var hmacs = auth.JwtAlgorithms.Count(name => HmacAlgorithms.Contains(PyText.PyStrip(name).ToUpperInvariant()));
        if (hmacs > 0 && (hmacs < auth.JwtAlgorithms.Count
            || PublicKeyText.IsKey(auth.JwtPublicKeyPem ?? "")
            || !string.IsNullOrEmpty(auth.JwtJwksUrl)))
        {
            throw new ArgumentException(
                "auth.jwt_algorithms must not combine HMAC (HS256/HS384/HS512) with asymmetric "
                + "algorithms or an asymmetric verification key (PEM public key / JWKS URL). Accepting "
                + "both enables JWT algorithm-confusion forgery — use only HMAC or only asymmetric algorithms.");
        }
    }

    internal static SecurityKey FromText(string text)
    {
        if (!PublicKeyText.IsKey(text))
        {
            return FromSecret(Encoding.UTF8.GetBytes(text));
        }

        try
        {
            // An OpenSSH key counts only at the very start, as PyJWT has it.
            return text.StartsWith("ssh-rsa", StringComparison.Ordinal)
                || text.StartsWith("ssh-ed25519", StringComparison.Ordinal)
                || text.StartsWith("ecdsa-sha2-", StringComparison.Ordinal)
                ? FromOpenSsh(text)
                : FromPem(text);
        }
        catch (Exception ex) when (ex is ArgumentException or FormatException or CryptographicException)
        {
            throw new SecurityTokenException("failed to parse jwt_public_key_pem as a public key", ex);
        }
    }

    /// <summary>
    /// An HMAC pads a key with zeros up to its block, so these are the same key.
    /// The library asks for 512 bits before it computes an HS512; a secret under
    /// the 256 bits it asks of an HS256 stays as it is, and refused.
    /// </summary>
    internal static SymmetricSecurityKey FromSecret(byte[] secret)
    {
        if (secret.Length is >= 32 and < 64)
        {
            Array.Resize(ref secret, 64);
        }

        return new SymmetricSecurityKey(secret);
    }

    internal static ECDsaSecurityKey FromPoint(string curve, byte[] x, byte[] y) =>
        new(ECDsa.Create(new ECParameters
        {
            Curve = ECCurve.CreateFromFriendlyName(curve),
            Q = new ECPoint { X = x, Y = y },
        }));

    /// <summary>A certificate is not a key, and verifies nothing.</summary>
    private static AsymmetricSecurityKey FromPem(string pem)
    {
        if (PemEncoding.TryFind(pem, out var found) && pem[found.Label] == "PUBLIC KEY"
            && BouncyKey.FromDer(Convert.FromBase64String(pem[found.Base64Data])) is { } key)
        {
            return key;
        }

        var rsa = RSA.Create();
        try
        {
            rsa.ImportFromPem(pem);
            return new RsaSecurityKey(rsa);
        }
        catch (Exception ex) when (ex is ArgumentException or CryptographicException)
        {
            rsa.Dispose();
        }

        var ec = ECDsa.Create();
        ec.ImportFromPem(pem);
        return new ECDsaSecurityKey(ec);
    }

    /// <summary><c>type base64 comment</c>, where the base64 is a list of fields (RFC 4253, 5656, 8709).</summary>
    private static AsymmetricSecurityKey FromOpenSsh(string line)
    {
        var parts = line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        var fields = Fields(Convert.FromBase64String(parts.ElementAtOrDefault(1) ?? ""));
        var isEdwards = parts[0] == "ssh-ed25519";
        if (fields.Count != (isEdwards ? 2 : 3) || Encoding.UTF8.GetString(fields[0]) != parts[0])
        {
            throw new FormatException("not an OpenSSH public key");
        }

        if (isEdwards)
        {
            return BouncyKey.Ed25519(fields[1]);
        }

        if (parts[0] == "ssh-rsa")
        {
            var rsa = RSA.Create();
            rsa.ImportParameters(new RSAParameters { Exponent = Unsigned(fields[1]), Modulus = Unsigned(fields[2]) });
            return new RsaSecurityKey(rsa);
        }

        // An uncompressed point: 4, x, y.
        var point = fields[2];
        var half = point.Length / 2;
        return FromPoint(Encoding.UTF8.GetString(fields[1]), point[1..(half + 1)], point[(half + 1)..]);
    }

    private static List<byte[]> Fields(ReadOnlySpan<byte> blob)
    {
        var fields = new List<byte[]>();
        while (blob.Length > 0)
        {
            var end = 4 + (long)BinaryPrimitives.ReadUInt32BigEndian(blob);
            if (end > blob.Length)
            {
                throw new FormatException("a field of the key is cut short");
            }

            fields.Add(blob[4..(int)end].ToArray());
            blob = blob[(int)end..];
        }

        return fields;
    }

    /// <summary>A number is written with a leading zero byte where its first bit is set.</summary>
    private static byte[] Unsigned(byte[] number) => number is [0, .. var rest] ? rest : number;
}
