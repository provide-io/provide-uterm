//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;

namespace Provide.Uterm.Auth;

/// <summary>Fingerprints of SSH keys. Port of <c>provide.uterm.auth</c>.</summary>
public static class SshAuth
{
    private static readonly string[] TextKeyPrefixes = ["ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"];

    /// <summary>
    /// Compute an OpenSSH-style SHA256 fingerprint from raw key bytes.
    /// Returns a string like "SHA256:…".
    /// </summary>
    public static string FingerprintFromOpenSshBlob(byte[] blob)
    {
        return FingerprintFromWireKey(CoerceToBinaryPubkey(blob));
    }

    /// <summary>The OpenSSH-style SHA256 fingerprint of a key in SSH wire format.</summary>
    public static string FingerprintFromWireKey(byte[] key) =>
        "SHA256:" + Convert.ToBase64String(SHA256.HashData(key)).TrimEnd('=');

    private static bool HasKeytypePrefix(string s) =>
        TextKeyPrefixes.Any(p => s.StartsWith(p, StringComparison.Ordinal));

    private static byte[] CoerceToBinaryPubkey(byte[] blob)
    {
        var stripped = Encoding.Latin1.GetString(blob).Trim(' ', '\t', '\n', '\r', '\v', '\f');
        if (HasKeytypePrefix(stripped))
        {
            var parts = stripped.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length < 2)
            {
                throw new FormatException("malformed OpenSSH public key line");
            }

            return Convert.FromBase64String(parts[1]);
        }

        return blob; // already the wire format, in which every byte counts
    }
}
