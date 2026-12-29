//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using Org.BouncyCastle.Asn1;
using Org.BouncyCastle.Asn1.Sec;
using Org.BouncyCastle.Asn1.X509;
using Org.BouncyCastle.Asn1.X9;
using Org.BouncyCastle.Crypto.Parameters;
using Org.BouncyCastle.Security;
using Tomlyn.Model;

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// The rules of <c>auth.gateways</c>, the SSH gateways people may log in through.
/// Port of <c>server/config_schema_gateway.py</c>.
/// </summary>
internal static partial class GatewayRules
{
    private const string Name = "auth.gateways";
    private const string NoPublicKey = "is not a public key in PEM";
    private const int MaxKeyIdleDays = 365;
    private static readonly AlgorithmIdentifier P256 = new(X9ObjectIdentifiers.IdECPublicKey, SecObjectIdentifiers.SecP256r1);
    private static readonly string[] Keys = ["id", "public_key", "allow_admin"];

    /// <summary>What is wrong with the list, and otherwise the list.</summary>
    public static (string? Problem, object? Value) Read(object? value)
    {
        if (value is not (TomlArray or TomlTableArray)) return ("Input should be a valid list", null);
        var gateways = ((IEnumerable)value).Cast<object?>().ToList();
        if (gateways.Exists(one => one is not TomlTable)) return ("Input should be a valid dictionary or instance of GatewayConfig", null);
        var ids = new HashSet<string>();
        var keys = new Dictionary<string, string>();
        foreach (var (index, gateway) in gateways.Cast<TomlTable>().Index())
        {
            if (Problem(gateway) is { } problem) return ($"{Name}.{index}{problem}", null);
        }

        foreach (var gateway in gateways.Cast<TomlTable>())
        {
            var id = (string)gateway["id"];
            if (!ids.Add(id)) return ($"{Name}: the id '{id}' is there twice", null);
            // The point and not the text: PEM can be written in many ways.
            var point = Convert.ToHexString(LoadKey((string)gateway["public_key"]).Q.GetEncoded(false));
            if (!keys.TryAdd(point, id)) return ($"{Name}: '{keys[point]}' and '{id}' have the same public_key", null);
        }

        return (null, gateways);
    }

    /// <summary>What a table says that <see cref="Read"/> has found nothing wrong with.</summary>
    public static GatewayConfig Build(TomlTable gateway)
    {
        var allowAdmin = false;
        if (gateway.TryGetValue("allow_admin", out var written)) LaxValue.Flag(written, out allowAdmin);
        return new((string)gateway["id"], (string)gateway["public_key"], allowAdmin);
    }

    public static string? KeyIdleDays(object days) => (long)days is >= 1 and <= MaxKeyIdleDays
        ? null
        : $"auth.ssh_key_max_idle_days must be 1 to {MaxKeyIdleDays}, got: {days}";

    /// <summary>Whether <paramref name="text"/> may name a gateway.</summary>
    public static bool IsGatewayId(string text) => GatewayId().IsMatch(text);

    /// <summary>The public key of a gateway from its PEM.</summary>
    /// <exception cref="FormatException">It is no P-256 public key. What was pasted there may be a private key, and is not quoted.</exception>
    public static ECPublicKeyParameters LoadKey(string pem)
    {
        try
        {
            var fields = PemEncoding.Find(pem);
            if (pem[fields.Label] != "PUBLIC KEY") throw new FormatException(NoPublicKey);
            var key = SubjectPublicKeyInfo.GetInstance(Asn1Object.FromByteArray(Convert.FromBase64String(pem[fields.Base64Data])));
            // Only a P-256 key is looked at more closely.
            if (key.Algorithm.Equals(P256)) return (ECPublicKeyParameters)PublicKeyFactory.CreateKey(key);
        }
        catch (Exception)
        {
            throw new FormatException(NoPublicKey);
        }

        throw new FormatException("is not a P-256 key");
    }

    /// <summary>What is wrong with one gateway, after its place in the list.</summary>
    private static string? Problem(TomlTable gateway)
    {
        if (gateway.Keys.FirstOrDefault(key => !Keys.Contains(key)) is { } unknown) return $".{unknown}: Extra inputs are not permitted";
        foreach (var key in Keys[..2])
        {
            if (!gateway.TryGetValue(key, out var written)) return $".{key}: Field required";
            if (LaxValue.Text(written, out _) is { } noText) return $".{key}: {noText}";
        }

        if (gateway.TryGetValue("allow_admin", out var admin) && LaxValue.Flag(admin, out _) is { } noFlag) return $".allow_admin: {noFlag}";
        var id = (string)gateway["id"];
        if (!IsGatewayId(id))
        {
            return $": {Name}: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; "
                + $"got: '{id[..Math.Min(id.Length, 80)]}'";
        }

        try
        {
            LoadKey((string)gateway["public_key"]);
            return null;
        }
        catch (FormatException refused)
        {
            return $": {Name}: public_key of '{id}' {refused.Message}";
        }
    }

    [GeneratedRegex(@"\A[a-z0-9][a-z0-9-]{0,62}\z")]
    private static partial Regex GatewayId();
}
