//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Server;

/// <summary>What the host of a URL means without asking DNS, for a request whose name a proxy will resolve.</summary>
internal static partial class WrittenHost
{
    [GeneratedRegex(@"^[^:/]+://(?:[^/?#\\]*@)?(\[[^\]]*\]|[^:/?#\\]*)", RegexOptions.CultureInvariant)]
    private static partial Regex HostOfUrl();

    [GeneratedRegex(@"^[a-z0-9_-]+(\.[a-z0-9_-]+)*\z", RegexOptions.CultureInvariant)]
    private static partial Regex Name();

    [GeneratedRegex(@"(^|\.)([0-9]+|0x[0-9a-f]*)\z", RegexOptions.CultureInvariant)]
    private static partial Regex Number();

    /// <summary>
    /// The host as <paramref name="url"/> spells it. <see cref="Uri"/> rewrites the
    /// numeric spellings of IPv4, which must be seen to be refused.
    /// </summary>
    public static string Of(string url) => HostOfUrl().Match(url).Groups[1].Value;

    /// <summary>
    /// The addresses <paramref name="host"/> means: none for a name, null for a host
    /// that must be refused.
    /// </summary>
    /// <remarks>
    /// <c>localhost</c> and <c>*.localhost</c> are loopback. Refused are the metadata
    /// host name, and a host that others could read as an address this function does
    /// not see: the numeric spellings of IPv4 (<c>127.1</c>, <c>0x7f.1</c>), and
    /// non-ASCII or percent-encoded digits and dots.
    /// </remarks>
    public static IReadOnlyList<IPAddress>? Addresses(string host)
    {
        var name = host.ToLowerInvariant();
        if (name.StartsWith('['))
        {
            return IPAddress.TryParse(name.Replace("%25", "%", StringComparison.Ordinal), out var v6) ? [v6] : null;
        }

        name = name.EndsWith('.') ? name[..^1] : name;
        if (name == "localhost" || name.EndsWith(".localhost", StringComparison.Ordinal))
        {
            return [IPAddress.Loopback, IPAddress.IPv6Loopback];
        }

        // Only the dotted quad: the parser reads the other spellings too.
        if (IPAddress.TryParse(name, out var v4) && v4.ToString() == name)
        {
            return [v4];
        }

        return name == "metadata.google.internal" || !Name().IsMatch(name) || Number().IsMatch(name) ? null : [];
    }
}
