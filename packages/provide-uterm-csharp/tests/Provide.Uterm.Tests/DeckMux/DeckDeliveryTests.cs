//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.DeckMux;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.DeckMuxServices;

public sealed class DeckDeliveryTests
{
    [Theory]
    [InlineData("role")]
    [InlineData("worker")]
    [InlineData("owner")]
    [InlineData("identity")]
    [InlineData("release")]
    public void Queued_text_expires_if_control_changes_during_the_public_send(string change)
    {
        using var ownerPage = new ScriptedWebSocket();
        using var firstPage = new ScriptedWebSocket();
        using var secondPage = new ScriptedWebSocket();
        var state = new WorkerTermState();
        var store = new PresenceStore();
        var room = new UtermServer.DeckRoom(store, new() { KeystrokeQueue = "replay", AutoTransferIdleS = 30 });
        UtermServer.BrowserWsConn Join(ScriptedWebSocket page, string user)
        {
            var tab = new UtermServer.BrowserWsConn(page);
            state.Browsers.Add(tab, "admin");
            room.Members.Add(tab, user);
            if (!store.TryGet(user, out _)) store.Add(user, user, "", "admin", "");
            return tab;
        }
        var owner = Join(ownerPage, "owner");
        var first = Join(firstPage, "next");
        var second = Join(secondPage, "next");
        room.Step(0, state, owner, new() { ["type"] = "control_request" });
        room.Step(1, state, first, new() { ["type"] = "queued_input", ["keys"] = "first" });
        room.Step(2, state, second, new() { ["type"] = "queued_input", ["keys"] = "other" });
        var transfer = room.Step(31, state, null, null);
        var notice = transfer[^1];
        Assert.Same(first, notice.To);
        Assert.Equal("first", notice.Frame["queued_keys"]);
        Assert.True(room.MaySend(state, notice));
        switch (change)
        {
            case "role": state.Browsers[first] = "viewer"; break;
            case "worker": state.WorkerArrival++; break;
            case "owner": store.Remove("next"); break;
            case "identity": room.Members[first] = "other"; break;
            case "release":
                room.Step(32, state, first, new() { ["type"] = "control_request" });
                var again = room.Step(33, state, second, new() { ["type"] = "control_request" });
                Assert.All(again, n => Assert.Equal("", n.Frame["queued_keys"]));
                break;
        }
        Assert.False(room.MaySend(state, notice));
    }
}
