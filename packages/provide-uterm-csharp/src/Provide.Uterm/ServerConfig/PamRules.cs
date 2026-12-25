//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Tomlyn.Model;

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// What the settings of <c>[pam]</c> have to agree on (Python <c>config_schema.PamConfig</c>).
/// None has an effect here; a file the reference would not start with is refused all the same.
/// </summary>
internal static class PamRules
{
    private const double MinHookTimeoutS = 0.1;
    private const double MaxHookTimeoutS = 5.0;

    /// <exception cref="ArgumentException">They do not.</exception>
    public static void Require(TomlTable pam)
    {
        SecureUrl.Require(pam, "pam", "relay_url");
        SecureUrl.Require(pam, "pam", "capture_owner_hook_url");
        if (pam.TryGetValue("capture_owner", out var owner) && owner is "hook")
        {
            foreach (var needed in new[] { "capture_owner_hook_url", "capture_owner_hook_secret" })
            {
                // Nobody signs with a blank secret, and nobody meant to.
                if (!pam.TryGetValue(needed, out var given) || string.IsNullOrWhiteSpace(given as string))
                {
                    throw new ArgumentException($"pam.{needed} is required when pam.capture_owner is hook");
                }
            }
        }

        if (pam.TryGetValue("capture_owner_hook_timeout_s", out var timeout) && timeout is not (>= MinHookTimeoutS and <= MaxHookTimeoutS))
        {
            throw new ArgumentException(
                $"pam.capture_owner_hook_timeout_s must be between 0.1 and 5.0, got: {ConfigLoader.PyFloat((double)timeout)}");
        }
    }

    /// <summary>
    /// <paramref name="value"/> as Python's <c>oct()</c> writes it: the sign
    /// ahead of the <c>0o</c> prefix. <c>Convert.ToString(long, 8)</c> would
    /// write a negative value in two's complement instead.
    /// </summary>
    public static string Octal(long value)
    {
        // The magnitude as unsigned, so long.MinValue has one too.
        var magnitude = value < 0 ? (ulong)(-(value + 1)) + 1 : (ulong)value;
        var digits = new System.Text.StringBuilder();
        do
        {
            digits.Insert(0, (char)('0' + (int)(magnitude % 8)));
            magnitude /= 8;
        }
        while (magnitude > 0);

        return (value < 0 ? "-0o" : "0o") + digits;
    }
}
