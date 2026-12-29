//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Numerics;
using System.Text.RegularExpressions;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// Tells a public key from a shared secret. Both are configured as text in the same
/// setting, and a public key taken for an HMAC secret lets anybody who has read it
/// sign. Port of Python's <c>server/public_key_text.py</c>.
/// </summary>
internal static class PublicKeyText
{
    private const byte Integer = 0x02;
    private const byte BitString = 0x03;
    private const byte Oid = 0x06;
    private const byte Sequence = 0x30;

    /// <summary>A PEM or SSH2 header anywhere, or an OpenSSH public key.</summary>
    private static readonly Regex Marked = new(
        @"----[- ]BEGIN |\A[\s\x1c-\x1f]*(?:ssh-(?:rsa|dss|ed25519)|ecdsa-sha2-nistp\d+|sk-(?:ssh|ecdsa)-\S+)[\s\x1c-\x1f]",
        RegexOptions.Compiled | RegexOptions.CultureInvariant);

    private static readonly Regex Base64 = new(@"\A([A-Za-z0-9+/_-]+)=*\z", RegexOptions.Compiled | RegexOptions.CultureInvariant);
    private static readonly Regex Space = new(@"[\s\x1c-\x1f]+", RegexOptions.Compiled | RegexOptions.CultureInvariant);

    /// <summary>Whether <paramref name="text"/> is, or holds, a key anybody may know.</summary>
    internal static bool IsKey(string text) => Marked.IsMatch(text) || IsPublicDer(FromBase64(text));

    /// <summary>What the text spells in either base64 alphabet, padded or not; empty if nothing.</summary>
    private static byte[] FromBase64(string text)
    {
        var match = Base64.Match(Space.Replace(text, ""));
        var digits = match.Groups[1].Value.Replace('-', '+').Replace('_', '/');
        if (digits.Length % 4 == 1)
        {
            return [];
        }

        // Filled up with digits, not with padding: the last one may have bits to
        // spare, and .NET refuses padding after bits that are not zero.
        var data = Convert.FromBase64String(digits.PadRight((digits.Length + 3) / 4 * 4, 'A'));
        return data[..(digits.Length * 6 / 8)];
    }

    /// <summary>The DER elements the data consists of, as tag and content; none unless they fill it.</summary>
    private static List<(byte Tag, byte[] Content)> Elements(ReadOnlySpan<byte> data)
    {
        var found = new List<(byte, byte[])>();
        while (data.Length > 0)
        {
            var size = new BigInteger(data.Length > 1 ? data[1] : 0);
            var start = 2;
            if (size >= 0x80)
            {
                start += (int)size - 0x80;
                size = new BigInteger(data[2..Math.Min(start, data.Length)], isUnsigned: true, isBigEndian: true);
            }

            if (start + size > data.Length)
            {
                return [];
            }

            var end = start + (int)size;
            found.Add((data[0], data[start..end].ToArray()));
            data = data[end..];
        }

        return found;
    }

    /// <summary>Whether the data is a SubjectPublicKeyInfo, a PKCS#1 public key or a certificate.</summary>
    private static bool IsPublicDer(byte[] data)
    {
        if (Elements(data) is not [(Sequence, var content)])
        {
            return false;
        }

        // The algorithm stands before the bits, and starts with its name.
        return Elements(content) switch
        {
            [(Integer, _), (Integer, _)] => true,
            [(Sequence, var algorithm), (BitString, _)] => Elements(algorithm) is [(Oid, _), ..],
            [(Sequence, _), (Sequence, var algorithm), (BitString, _)] => Elements(algorithm) is [(Oid, _), ..],
            _ => false,
        };
    }
}
