//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Server;

namespace Provide.Uterm.Tests.Server;

public sealed class ConnectorPeerEgressTests
{
    [Theory]
    [InlineData("169.254.169.254", false, "metadata")]
    [InlineData("64:ff9b::169.254.169.254", true, "metadata")]
    [InlineData("::ffff:127.0.0.1", true, "internal")]
    [InlineData("::1", true, "internal")]
    [InlineData("10.18.3.1", true, "internal")]
    [InlineData("10.18.3.1", false, null)]
    [InlineData("127.0.0.1", false, null)]
    [InlineData("8.8.8.8", true, null)]
    public void Peer_addresses_use_the_same_policy_as_lookup_results(string ip, bool blockPrivate, string? blocked)
    {
        var address = IPAddress.Parse(ip);
        if (blocked is null) EgressGuard.AssertPeerAllowed(address, blockPrivate);
        else
        {
            var refusal = Assert.Throws<EgressBlockedException>(() => EgressGuard.AssertPeerAllowed(address, blockPrivate));
            Assert.Equal($"connector peer '{address}' is a blocked {blocked} address", refusal.Message);
        }
    }
}
