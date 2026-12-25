//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// The rule for a configured outbound URL: <c>https://</c>, or <c>http://</c> to
/// a loopback host. These channels carry secrets, so cleartext to a routable
/// host is refused.
/// </summary>
internal static class SecureUrl
{
    private static readonly HashSet<string> LoopbackHosts = new(StringComparer.Ordinal) { "localhost", "127.0.0.1", "::1" };

    /// <summary>Refuse <paramref name="url"/>, named <paramref name="field"/>, in the reference's words.</summary>
    /// <exception cref="ArgumentException">The URL breaks the rule. An unset one does not.</exception>
    public static void Require(string? url, string field)
    {
        if (string.IsNullOrEmpty(url))
        {
            return;
        }

        if (!Uri.TryCreate(url, UriKind.Absolute, out var parsed) || parsed.Scheme is not ("http" or "https"))
        {
            throw new ArgumentException($"{field} must use http(s)");
        }

        // A host that merely ends in the word localhost is somebody else's.
        var host = parsed.DnsSafeHost.ToLowerInvariant();
        if (parsed.Scheme == "http" && !LoopbackHosts.Contains(host) && !host.EndsWith(".localhost", StringComparison.Ordinal))
        {
            throw new ArgumentException($"{field} must use https:// (cleartext http:// is only allowed for loopback hosts)");
        }
    }
}
