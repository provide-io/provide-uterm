//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

global using static Provide.Uterm.Tests.FreePorts;

using System.Net;
using System.Net.Sockets;

namespace Provide.Uterm.Tests;

/// <summary>Ports for the servers of the tests.</summary>
/// <remarks>
/// A port that the system chose and got back may be given to any other program, or to
/// the next connection, before the test listens on it. These are below the range the
/// system chooses from (32768 on Linux, 49152 on macOS), and each is given out once.
/// </remarks>
internal static class FreePorts
{
    private const int First = 20_000;
    private const int Count = 12_000;
    private static int _next = Random.Shared.Next(Count);

    /// <summary>A port nobody listens on, neither on the loopback nor on every address.</summary>
    public static int FreePort()
    {
        while (true)
        {
            var port = First + (int)((uint)Interlocked.Increment(ref _next) % Count);
            if (IsFree(IPAddress.Any, port) && IsFree(IPAddress.Loopback, port)) return port;
        }
    }

    private static bool IsFree(IPAddress address, int port)
    {
        using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
        try
        {
            socket.Bind(new IPEndPoint(address, port));
            return true;
        }
        catch (SocketException)
        {
            return false;
        }
    }
}
