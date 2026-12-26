//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;

namespace Provide.Uterm.Connectors;

/// <summary>What the other side said: bytes, or text when the protocol says that it is.</summary>
internal sealed record UpstreamData(byte[] Bytes, bool IsText = false);

/// <summary>The connection of an <see cref="UpstreamConnector"/>, which is made and ended once.</summary>
internal interface IUpstreamWire
{
    /// <summary>Connect, if the session may go there.</summary>
    /// <exception cref="Server.EgressBlockedException">It may not.</exception>
    Task ConnectAsync(CancellationToken ct);

    /// <summary>The address at the other end, if that can be told.</summary>
    IPAddress? Peer { get; }

    /// <summary>What it says next, or null at its end. After a failed send too, until all is read.</summary>
    Task<UpstreamData?> ReceiveAsync(CancellationToken ct);

    Task SendAsync(byte[] data, CancellationToken ct);

    Task DisconnectAsync();
}
