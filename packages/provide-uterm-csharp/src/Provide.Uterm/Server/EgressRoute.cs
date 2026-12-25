//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;

namespace Provide.Uterm.Server;

/// <summary>How one outbound webhook request may leave: the addresses that passed the guard.</summary>
/// <remarks>
/// They are tried in order. The host name is never resolved again to connect,
/// because a second DNS answer is one nobody checked.
/// </remarks>
/// <param name="Addresses">The only addresses to dial.</param>
/// <param name="ViaProxy">The request goes through the egress proxy, and the addresses are the proxy's own.</param>
public sealed record EgressRoute(IReadOnlyList<IPAddress> Addresses, bool ViaProxy = false);
