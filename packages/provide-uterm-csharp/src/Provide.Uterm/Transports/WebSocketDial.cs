//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;

namespace Provide.Uterm.Transports;

/// <summary>How every client of ours opens a WebSocket.</summary>
internal static class WebSocketDial
{
    /// <summary>
    /// A <see cref="ClientWebSocket"/> by itself follows redirects, and takes its headers
    /// along: what a client carries is for the server that it was given.
    /// </summary>
    private static readonly HttpMessageInvoker NoRedirects = new(new SocketsHttpHandler { AllowAutoRedirect = false });

    /// <summary>Connect to this server. A redirect is a failure that names its status, and not where it leads.</summary>
    internal static Task ConnectAsync(ClientWebSocket socket, Uri uri, CancellationToken cancellationToken) =>
        socket.ConnectAsync(uri, NoRedirects, cancellationToken);
}
