//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;

namespace Provide.Uterm.Server;

/// <summary>
/// How a connector config may be shown. A session definition holds the
/// credentials its connector signs in with, so whatever shows one goes through
/// <see cref="Masked"/>; the connector is given the config as it is.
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
    /// credentials live; scheme, host, port and path stay readable.
    /// </summary>
    private static string DisplayUrl(string url)
    {
        var parts = UrlParts().Match(url).Groups;
        var authority = parts["authority"].Value;
        var at = authority.LastIndexOf('@');
        return parts["scheme"].Value
            + (at < 0 ? authority : "//" + Mask + authority[at..])
            + parts["path"].Value
            + (parts["query"].Length > 1 ? "?" + Mask : "")
            + (parts["fragment"].Length > 1 ? "#" + Mask : "");
    }

    // RFC 3986, appendix B: it matches any text.
    [GeneratedRegex(
        @"^(?<scheme>[^:/?#]+:)?(?<authority>//[^/?#]*)?(?<path>[^?#]*)(?<query>\?[^#]*)?(?<fragment>#.*)?",
        RegexOptions.Singleline | RegexOptions.CultureInvariant,
        matchTimeoutMilliseconds: 1000)]
    private static partial Regex UrlParts();
}
