//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using Provide.Uterm.ServerAuth;

namespace Provide.Uterm.SshLogin;

/// <summary>Counts who is at the gateway.</summary>
internal sealed class Doorway
{
    internal const int MaxWaitingPerAddress = 10;
    internal const int MaxConnections = 1_000;

    private const int PlaceBytes = 8;

    private readonly Lock _lock = new();
    private readonly Dictionary<string, int> _waiting = [];
    private int _connections;

    /// <summary>The address of a peer in the one form a pass takes: no zone, no mapped IPv4.</summary>
    internal static string AddressOf(IPAddress peer)
    {
        if (peer.IsIPv4MappedToIPv6) peer = peer.MapToIPv4();
        return peer.AddressFamily == AddressFamily.InterNetworkV6 ? GatewayPass.Shortest(peer) : peer.ToString();
    }

    /// <summary>Whether one more is let in from there.</summary>
    internal bool Come(string address)
    {
        var place = PlaceOf(address);
        lock (_lock)
        {
            var waiting = _waiting.GetValueOrDefault(place);
            if (_connections >= MaxConnections || waiting >= MaxWaitingPerAddress) return false;
            _connections++;
            _waiting[place] = waiting + 1;
            return true;
        }
    }

    internal void LoggedIn(string address)
    {
        var place = PlaceOf(address);
        lock (_lock)
        {
            if (--_waiting[place] == 0) _waiting.Remove(place);
        }
    }

    internal void Leave(string address, bool waiting)
    {
        lock (_lock) _connections--;
        if (waiting) LoggedIn(address);
    }

    /// <summary>One place has one IPv4 address, but a whole /64 of IPv6.</summary>
    private static string PlaceOf(string address) =>
        IPAddress.Parse(address) is { AddressFamily: AddressFamily.InterNetworkV6 } six ? Convert.ToHexString(six.GetAddressBytes(), 0, PlaceBytes) : address;
}

/// <summary>
/// What is left to a connection of its environment, in all its shells together. A client may
/// send variables at any time, and one that was sent before counts again.
/// </summary>
internal sealed class Allowance
{
    internal const int MaxVariables = 32;
    internal const int MaxBytes = 1024;

    private int _variables;
    private long _bytes;

    /// <summary>Whether one more variable is taken.</summary>
    internal bool Take(int nameBytes, int valueBytes)
    {
        _variables++;
        _bytes += (long)nameBytes + valueBytes;
        return _variables <= MaxVariables && _bytes <= MaxBytes;
    }
}

/// <summary>The size of a visitor's window.</summary>
internal readonly record struct WindowSize(int Columns, int Rows)
{
    /// <summary>
    /// The most columns and rows that a terminal is taken to have. Its client may say any
    /// number of 32 bits, and what it is shown can be as long as it is high.
    /// </summary>
    private const int Most = 1_000;

    internal static WindowSize Of(uint columns, uint rows) => new((int)Math.Min(columns, Most), (int)Math.Min(rows, Most));
}
