//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.Server;

namespace Provide.Uterm.ServerConfig;

/// <summary>
/// <c>security.egress_proxy_url</c>: the HTTP proxy that outbound requests leave through.
/// </summary>
/// <remarks>
/// Its credentials are a secret. They are in <see cref="Authorization"/> only,
/// which nothing but the request to the proxy may read.
/// </remarks>
public sealed partial class EgressProxy
{
    private const string Field = "security.egress_proxy_url";

    private readonly string _shown;

    private EgressProxy(Uri url, string? authorization, string shown) =>
        (Url, Authorization, _shown) = (url, authorization, shown);

    /// <summary>Where the proxy is, without its credentials.</summary>
    public Uri Url { get; }

    /// <summary>The <c>Proxy-Authorization</c> header, if there are credentials.</summary>
    internal string? Authorization { get; }

    /// <summary>The setting as it may be shown: the credentials, if it has any, are <c>***</c>.</summary>
    public override string ToString() => _shown;

    [GeneratedRegex(@"[\x00-\x20\x7f\\]", RegexOptions.CultureInvariant)]
    private static partial Regex ControlSpaceOrBackslash();

    [GeneratedRegex(
        @"^(?<scheme>https?)://((?<user>[^/?#@]*)@)?(?<host>\[[^\]/?#]*\]|[^:/?#@\[\]]*)(?<more>[^/?#]*)(?<path>[^?#]*)(?<rest>.*)$",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex Shape();

    /// <summary>Read the setting, or refuse it in the reference's words.</summary>
    /// <remarks>
    /// The address is the operator's choice, so it may be private or loopback; a
    /// cloud-metadata address is never one. No message quotes any part of the
    /// value: what is wrong with it may be that its password is in the wrong place.
    /// </remarks>
    /// <exception cref="ArgumentException">The value does not name an HTTP proxy.</exception>
    public static EgressProxy Parse(string value)
    {
        if (ControlSpaceOrBackslash().IsMatch(value))
        {
            throw new ArgumentException($"{Field} must not contain spaces, control characters or backslashes");
        }

        var shape = Shape().Match(value);
        if (!shape.Success)
        {
            throw new ArgumentException($"{Field} must use http or https");
        }

        var more = shape.Groups["more"].Value;
        if (more.Contains('@') || (shape.Groups["host"].Length == 0 && more is ("" or [':', ..])))
        {
            throw new ArgumentException($"{Field} must include a host");
        }

        // No port at all is told apart from one that cannot be read.
        var port = 0;
        if (more.Length > 1 && !(more[0] == ':' && more[1..].All(char.IsAsciiDigit) && int.TryParse(more[1..], out port) && port <= IPEndPoint.MaxPort))
        {
            throw new ArgumentException($"{Field} must be http(s)://host:port with a valid port");
        }

        if (port == 0)
        {
            throw new ArgumentException($"{Field} must include a port between 1 and 65535");
        }

        if (shape.Groups["path"].Value is not ("" or "/") || shape.Groups["rest"].Length > 0)
        {
            throw new ArgumentException($"{Field} must not have a path, a query or a fragment");
        }

        var host = shape.Groups["host"].Value;
        if (WrittenHost.Addresses(host) is not { } addresses
            || addresses.Any(a => EgressAddressPolicy.IsMetadata(EgressAddressPolicy.PolicyAddress(a))))
        {
            throw new ArgumentException($"{Field} host is not allowed");
        }

        var scheme = shape.Groups["scheme"].Value.ToLowerInvariant();
        var user = shape.Groups["user"];
        return new EgressProxy(
            new Uri($"{scheme}://{host}:{port}"),
            user.Success ? "Basic " + Convert.ToBase64String(Encoding.UTF8.GetBytes(Credentials(user.Value))) : null,
            user.Success ? $"{value[..value.IndexOf("://", StringComparison.Ordinal)]}://***@{value[(value.IndexOf('@') + 1)..]}" : value);
    }

    private static string Credentials(string userinfo)
    {
        var parts = userinfo.Split(':', 2);
        return $"{Uri.UnescapeDataString(parts[0])}:{(parts.Length > 1 ? Uri.UnescapeDataString(parts[1]) : "")}";
    }
}
