//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.DeckMux;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.DeckMuxServices;

public sealed class DeckMuxSweepTests
{
    [Fact]
    public void Owner_activity_resets_the_warning_and_replacement_discards_waiters()
    {
        using var a = new ScriptedWebSocket();
        using var b = new ScriptedWebSocket();
        using var c = new ScriptedWebSocket();
        var state = new WorkerTermState();
        var store = new PresenceStore();
        var room = new UtermServer.DeckRoom(store, new() { AutoTransferIdleS = 30, KeystrokeQueue = "display" });
        UtermServer.BrowserWsConn Join(ScriptedWebSocket page, string user)
        {
            var tab = new UtermServer.BrowserWsConn(page);
            state.Browsers.Add(tab, "admin");
            room.Members.Add(tab, user);
            store.Add(user, user, "", "admin", "");
            return tab;
        }
        var owner = Join(a, "a");
        var waiting = Join(b, "b");
        var another = Join(c, "c");
        List<UtermServer.Notice> Tick(double now) => room.Step(now, state, null, null);
        room.Step(0, state, owner, new() { ["type"] = "control_request" });
        Assert.Empty(room.Step(1, state, waiting, new() { ["type"] = "control_request" }));
        var update = Assert.Single(room.Step(2, state, another, new() { ["type"] = "queued_input", ["keys"] = "before" }));
        Assert.True(room.MaySend(state, update));
        Assert.Empty(Tick(20));
        var warning = Assert.Single(Tick(21));
        Assert.Same(owner, warning.To);
        Assert.Equal(10d, warning.Frame["seconds_remaining"]);
        Assert.Equal("b", warning.Frame["to_user_id"]);
        Assert.Empty(Tick(22));
        Assert.Empty(room.Step(23, state, owner, new() { ["type"] = "input" }));
        Assert.Empty(Tick(31));
        Assert.Empty(room.Step(40, state, owner, new() { ["type"] = "presence_update", ["typing"] = true }));
        state.Browsers[waiting] = "viewer";
        Assert.Empty(Tick(59));
        Assert.Equal("c", Assert.Single(Tick(60)).Frame["to_user_id"]);
        state.WorkerArrival++;
        Assert.Empty(Tick(70));
        Assert.Null(store.GetOwner());
        Assert.False(room.MaySend(state, update));
        var now = room.Step(71, state, another, new() { ["type"] = "control_request" });
        Assert.All(now, notice => Assert.Equal("", notice.Frame["queued_keys"]));
    }

    private sealed class FirstPage(ScriptedWebSocket page, Action onSend) : UtermServer.BrowserWsConn(page)
    {
        public override async Task SendTextAsync(string payload, CancellationToken cancellationToken = default)
        {
            await base.SendTextAsync(payload, cancellationToken);
            onSend();
        }
    }

    [Fact]
    public async Task Broken_pages_do_not_stop_a_handoff_and_a_late_revocation_prevents_replay()
    {
        using var broken = new ScriptedWebSocket { SendError = new IOException() };
        using var publicPage = new ScriptedWebSocket();
        using var next = new ScriptedWebSocket();
        var state = new WorkerTermState();
        var store = new PresenceStore();
        var room = new UtermServer.DeckRoom(store, new() { AutoTransferIdleS = 5 });
        var recipient = new UtermServer.BrowserWsConn(next);
        var owner = new FirstPage(publicPage, () => state.Browsers[recipient] = "viewer");
        void Register(UtermServer.BrowserWsConn tab, string user)
        {
            state.Browsers.Add(tab, "admin");
            room.Members.Add(tab, user);
            store.Add(user, user, "", "admin", "");
        }
        Register(new UtermServer.BrowserWsConn(broken), "bad");
        Register(owner, "owner");
        Register(recipient, "next");
        room.Step(0, state, owner, new() { ["type"] = "control_request" });
        room.Step(1, state, recipient, new() { ["type"] = "queued_input", ["keys"] = "private" });
        var notices = room.Step(6, state, null, null);
        await UtermServer.SendNoticesAsync(notices, notice => room.MaySend(state, notice), default);
        Assert.Single(publicPage.Sent);
        Assert.Empty(next.Sent);
    }
}
