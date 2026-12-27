//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tunnel;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Tests.Server;

public sealed class TunnelBoundaryTests
{
    [Fact]
    public void Sweeping_expires_invitations_independently_of_active_tokens()
    {
        var store = new MemoryTunnelStore();
        store.PutToken("one", new TokenRecord { ExpiresAt = 5 });
        store.PutInvite("expired", new Invite { SessionId = "one", ExpiresAt = 4 });
        store.PutInvite("current", new Invite { SessionId = "one", ExpiresAt = 6 });
        store.ForgetEnded(6, id => id == "one");
        Assert.NotNull(store.GetToken("one"));
        Assert.Null(store.ConsumeInvite("expired"));
        Assert.Equal("one", store.ConsumeInvite("current")?.SessionId);
        store.ForgetEnded(7, _ => false);
        Assert.Null(store.GetToken("one"));
    }

    [Fact]
    public void Configuration_checks_integer_length_before_parsing()
    {
        Assert.Null(LaxValue.Whole(new string('9', 4300), out var largest));
        Assert.Equal(long.MaxValue, largest);
        Assert.Equal("Unable to parse input string as an integer, exceeded maximum size",
            LaxValue.Whole(new string('9', 4301), out _));
    }

    [Fact]
    public async Task A_short_banner_closes_the_owned_stream()
    {
        await using var client = new RfbClient();
        var stream = new MemoryStream("RFB"u8.ToArray());
        await Assert.ThrowsAsync<EndOfStreamException>(() => client.StartAsync(stream, CancellationToken.None));
        Assert.False(stream.CanRead);
        Assert.False(client.IsConnected);
    }
}
