//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Text.RegularExpressions;

namespace Provide.Uterm.Server;

/// <summary>
/// How a URL from the configuration may be shown. A connector's config, which holds
/// the credentials it signs in with, is not shown at all.
/// </summary>
internal static partial class ConnectorSecrets
{
    internal const string Mask = "***";

    /// <summary>
    /// Mask the user info, query and fragment of a URL, where an endpoint's
    /// credentials live; scheme, host, port and path stay readable. One that cannot
    /// be read is masked whole, and so is one with an <c>@</c> after the host: a user
    /// name or a password with a <c>/</c>, <c>?</c> or <c>#</c> in it ended the host
    /// early there, and what looks like host, port and path is part of it.
    /// </summary>
    internal static string DisplayUrl(string url) => Shown(url, Mask + "@", "?" + Mask, "#" + Mask);

    /// <summary>
    /// Where <paramref name="url"/> leads, for errors and logs: without its user info, query
    /// and fragment. One that cannot be read is masked whole.
    /// </summary>
    internal static string PlaceOf(string url) => Shown(url, "", "", "");

    private static string Shown(string url, string userInfo, string query, string fragment)
    {
        var parts = UrlParts().Match(url).Groups;
        var authority = parts["authority"].Value;
        var at = authority.LastIndexOf('@');
        if ((authority.Length > 0 && !IsReadable(authority[..Math.Max(at, 0)], authority[Math.Max(at + 1, 2)..]))
            || url.AsSpan(parts["path"].Index).Contains('@'))
        {
            return Mask;
        }

        return parts["scheme"].Value.ToLowerInvariant()
            + (at < 0 ? authority : "//" + userInfo + authority[(at + 1)..])
            + parts["path"].Value
            + (parts["query"].Length > 1 ? query : "")
            + (parts["fragment"].Length > 1 ? fragment : "");
    }

    private static bool IsReadable(string userInfo, string host)
    {
        var parts = HostAndPort().Match(host).Groups;
        var port = parts["port"].Value.TrimStart('0');
        var literal = parts["literal"];
        return parts[0].Success
            && userInfo.IndexOfAny(['[', ']']) < 0
            && (port.Length == 0 || (port.Length <= 5 && int.Parse(port, CultureInfo.InvariantCulture) <= IPEndPoint.MaxPort))
            && (!literal.Success
                || (IPAddress.TryParse(literal.Value, out var address) && address.AddressFamily == AddressFamily.InterNetworkV6));
    }

    [GeneratedRegex(
        @"^(?:\[(?<literal>[^\[\]]*)\]|[^\[\]:]*)(?::(?<port>[0-9]*))?\z",
        RegexOptions.CultureInvariant,
        matchTimeoutMilliseconds: 1000)]
    private static partial Regex HostAndPort();

    // RFC 3986, appendix B: it matches any text.
    [GeneratedRegex(
        @"^(?<scheme>[^:/?#]+:)?(?<authority>//[^/?#]*)?(?<path>[^?#]*)(?<query>\?[^#]*)?(?<fragment>#.*)?",
        RegexOptions.Singleline | RegexOptions.CultureInvariant,
        matchTimeoutMilliseconds: 1000)]
    private static partial Regex UrlParts();
}
