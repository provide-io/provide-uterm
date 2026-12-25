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
/// How a connector config, or any URL from the configuration, may be shown. A
/// session definition holds the credentials its connector signs in with, so whatever
/// shows one goes through <see cref="Masked"/>; the connector is given the config as it is.
/// </summary>
internal static partial class ConnectorSecrets
{
    private const string Mask = "***";

    /// <summary>A copy of <paramref name="config"/> with every credential masked, not removed: a reader still sees that one was given.</summary>
    public static Dictionary<string, object?> Masked(IReadOnlyDictionary<string, object?> config) =>
        config.ToDictionary(field => field.Key, field => Masked(field.Key, field.Value), StringComparer.Ordinal);

    private static object? Masked(string key, object? value) => key switch
    {
        "password" or "passphrase" or "secret" or "token" => Mask,
        "url" => value is string url ? DisplayUrl(url) : Mask,
        _ => key.StartsWith("client_key", StringComparison.Ordinal) ? Mask : value,
    };

    /// <summary>
    /// Mask the user info, query and fragment of a URL, where an endpoint's
    /// credentials live; scheme, host, port and path stay readable. One that cannot
    /// be read is masked whole: a password with a <c>/</c> in it, for instance, ends
    /// up where the port is looked for.
    /// </summary>
    internal static string DisplayUrl(string url)
    {
        var parts = UrlParts().Match(url).Groups;
        var authority = parts["authority"].Value;
        var at = authority.LastIndexOf('@');
        if (authority.Length > 0 && !IsReadable(authority[..Math.Max(at, 0)], authority[Math.Max(at + 1, 2)..]))
        {
            return Mask;
        }

        return parts["scheme"].Value
            + (at < 0 ? authority : "//" + Mask + authority[at..])
            + parts["path"].Value
            + (parts["query"].Length > 1 ? "?" + Mask : "")
            + (parts["fragment"].Length > 1 ? "#" + Mask : "");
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
