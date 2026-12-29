//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Security.Cryptography;
using System.Text;

namespace Provide.Uterm.ServerAuth;

/// <summary>
/// HMAC-SHA256 webhook request/response signing (Go serverauth/webhooksign.go parity).
/// Signature is over <c>timestamp + "." + body</c> and rendered as <c>sha256=&lt;hex&gt;</c>.
/// </summary>
public static class WebhookSigning
{
    /// <summary>Default max age for timestamp freshness (seconds).</summary>
    public const double DefaultMaxAgeS = 300.0;

    private const string Prefix = "sha256=";

    /// <summary>
    /// Build <c>sha256=&lt;hex&gt;</c> of HMAC-SHA256 over <c>timestamp + "." + body</c>.
    /// Byte-for-byte compatible with the Python/Go signers.
    /// </summary>
    public static string BuildWebhookSignature(string secret, ReadOnlySpan<byte> body, string timestamp)
    {
        var prefix = Encoding.UTF8.GetBytes(timestamp + ".");
        var signed = new byte[prefix.Length + body.Length];
        prefix.CopyTo(signed, 0);
        body.CopyTo(signed.AsSpan(prefix.Length));

        var key = Encoding.UTF8.GetBytes(secret);
        var hash = HMACSHA256.HashData(key, signed);
        return Prefix + Convert.ToHexString(hash).ToLowerInvariant();
    }

    /// <summary>
    /// The digest a fresh <c>X-Uterm-Signature</c> over <c>ts.body</c> holds, or null.
    /// </summary>
    /// <remarks>
    /// It names the message, where the header does not: the same digest can be written
    /// with or without its prefix, in other letters, with blanks around it.
    /// </remarks>
    public static string? VerifiedDigest(
        string secret,
        ReadOnlySpan<byte> body,
        string? signatureHeader,
        string? timestampHeader,
        double maxAgeS = DefaultMaxAgeS,
        double? now = null)
    {
        // Without a key anybody could sign, by an HMAC over an empty one.
        if (string.IsNullOrWhiteSpace(secret)
            || string.IsNullOrEmpty(signatureHeader)
            || string.IsNullOrEmpty(timestampHeader))
        {
            return null;
        }

        if (!double.TryParse(timestampHeader, NumberStyles.Float, CultureInfo.InvariantCulture, out var tsVal)
            // NaN compares false with everything, so it would pass the window
            // below at any age and make a captured request replayable forever.
            || !double.IsFinite(tsVal)
            || Math.Abs((now ?? WallClock()) - tsVal) > maxAgeS)
        {
            return null;
        }

        var supplied = signatureHeader.Trim();
        if (supplied.StartsWith(Prefix, StringComparison.OrdinalIgnoreCase))
        {
            supplied = supplied[Prefix.Length..].Trim();
        }

        var expected = BuildWebhookSignature(secret, body, timestampHeader)[Prefix.Length..];
        return CryptographicOperations.FixedTimeEquals(Encoding.UTF8.GetBytes(supplied), Encoding.UTF8.GetBytes(expected))
            ? expected
            : null;
    }

    /// <summary>
    /// Verify <c>X-Uterm-Signature</c> over ts.body and that the timestamp is fresh.
    /// When <paramref name="now"/> is null, uses the wall clock.
    /// </summary>
    public static bool VerifyWebhookSignature(
        string secret,
        ReadOnlySpan<byte> body,
        string? signatureHeader,
        string? timestampHeader,
        double maxAgeS = DefaultMaxAgeS,
        double? now = null) =>
        VerifiedDigest(secret, body, signatureHeader, timestampHeader, maxAgeS, now) is not null;

    /// <summary>Unix epoch seconds as float64 (Go wallClock parity).</summary>
    public static double WallClock() =>
        DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0;

    /// <summary>Format a timestamp for the X-Uterm-Timestamp header (shortest decimal form).</summary>
    public static string FormatTimestamp(double ts) =>
        ts.ToString("0.#############################", CultureInfo.InvariantCulture);
}
