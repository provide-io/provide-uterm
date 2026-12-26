//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text.RegularExpressions;
using Provide.Uterm.Bridge;

namespace Provide.Uterm.Server;

/// <summary>Where a session is to connect to, as its configuration says, and whether it may.</summary>
internal static partial class SessionTarget
{
    /// <summary>
    /// Why a session of this type must not be made with this configuration, or null. A type
    /// that is given no address is judged by nothing here.
    /// </summary>
    internal static async Task<string?> RefusalAsync(
        string type, IReadOnlyDictionary<string, object?> config, bool blocksPrivate, CancellationToken ct)
    {
        try
        {
            if (HostOf(type, config) is { } host) await EgressGuard.AssertConnectorTargetAllowedAsync(host, blocksPrivate, ct).ConfigureAwait(false);
            return null;
        }
        catch (Exception refused) when (refused is ArgumentException or InvalidOperationException)
        {
            return refused.Message;
        }
    }

    private static string? HostOf(string type, IReadOnlyDictionary<string, object?> config)
    {
        if (type == "websocket") return HostOfWebSocket(config.GetValueOrDefault("url"));
        if (type is not ("ssh" or "telnet")) return null;
        if (type == "ssh" && config.GetValueOrDefault("client_key_path") is not null)
        {
            throw new ArgumentException("ssh connector_config.client_key_path is not supported");
        }

        return config.GetValueOrDefault("host") is { } host ? PyValue.Text(host) : null;
    }

    /// <summary>The host of a WebSocket's address.</summary>
    /// <exception cref="ArgumentException">There is no address, or it is none of a WebSocket.</exception>
    internal static string HostOfWebSocket(object? url)
    {
        if (url is null) throw new ArgumentException("websocket connector requires connector_config.url");
        var parts = Url().Match(PyValue.Text(url)).Groups;
        var authority = parts["authority"].Value;
        var host = authority[(authority.LastIndexOf('@') + 1)..];
        if (authority.AsSpan().ContainsAny('[', ']'))
        {
            var literal = Literal().Match(authority).Groups["address"].Value;
            if (!IPAddress.TryParse(literal, out var address) || address.AddressFamily != AddressFamily.InterNetworkV6)
            {
                throw new ArgumentException("websocket connector_config.url is not a valid URL");
            }

            host = literal;
        }
        else
        {
            host = host.Split(':')[0];
        }

        if (parts["scheme"].Value.ToLowerInvariant() is not ("ws" or "wss")) throw new ArgumentException("websocket connector_config.url scheme must be ws or wss");
        return host.Length > 0 ? host.ToLowerInvariant() : throw new ArgumentException("websocket connector_config.url must include a host");
    }

    [GeneratedRegex(@"^[\0- ]*(?:(?<scheme>[A-Za-z][A-Za-z0-9+.-]*):)?(?://(?<authority>[^/?#]*))?", RegexOptions.CultureInvariant)]
    private static partial Regex Url();

    [GeneratedRegex(@"^(?:[^\[\]]*@)?\[(?<address>[^\[\]]*)\](?::[^\[\]]*)?\z", RegexOptions.CultureInvariant)]
    private static partial Regex Literal();
}
