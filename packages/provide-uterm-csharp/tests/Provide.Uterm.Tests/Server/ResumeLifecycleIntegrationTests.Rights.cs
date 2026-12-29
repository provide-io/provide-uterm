//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>What a resume token brings, to whom, and when. The cases of Go's ws_browser_resume_rights_test.go.</summary>
public sealed partial class ResumeLifecycleIntegrationTests
{
    /// <summary>A session "s" with a worker, and whoever attaches to it.</summary>
    private sealed class Resumption(C100Server server) : IAsyncDisposable
    {
        public C100Server Server => server;

        public RecordingWorker Worker { get; } = new();

        public ResumeTokenStore Tokens { get; } = (ResumeTokenStore)typeof(UtermServer)
            .GetField("_resumeTokens", System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.NonPublic)!
            .GetValue(server.Server)!;

        public List<string> Logged { get; } = [];

        public WorkerTermState State => server.Hub.Registry.Get("s")!;

        public static async Task<Resumption> StartAsync(bool allowStale = false)
        {
            Resumption? made = null;
            var server = await C100Server.StartAsync(new C100Server.Options
            {
                Configure = cfg =>
                {
                    cfg.AllowStaleOwnerRoleResume = allowStale;
                    cfg.Sessions = [Session()];
                },
                Hub = hub => hub.OnLog = (_, message) =>
                {
                    if (made is not null) lock (made.Logged) made.Logged.Add(message);
                },
            });
            made = new Resumption(server);
            server.Hub.Conn.RegisterWorker("s", made.Worker);
            made.State.InputMode = InputModes.Hijack;
            return made;
        }

        public static SessionDefinition Session() =>
            new() { SessionId = "s", Visibility = "public", Owner = "owner", InputMode = InputModes.Hijack, AutoStart = false };

        public async Task<(ClientWebSocket Socket, string Token)> AttachAsync(string role)
        {
            var socket = await server.BrowserAsync(server.Token("somebody", role), "s");
            return (socket, (await DrainHandshakeAsync(socket))["resume_token"]!.ToString()!);
        }

        public async Task HijackAsync(ClientWebSocket socket)
        {
            await SendControlAsync(socket, "hijack_request");
            await ReceiveUntilAsync(socket, frame => Type(frame) == "hijack_state" && frame["owner"] is "me");
        }

        /// <summary>The token of a browser that went while it held the hijack.</summary>
        public async Task<string> TokenOfAnOwnerAsync()
        {
            var (socket, token) = await AttachAsync("admin");
            await HijackAsync(socket);
            var told = Worker.Actions.Count;
            socket.Abort();
            await WaitUntilAsync(() => State.Browsers.Count == 0 && Worker.Actions.Count == told + 1);
            return token;
        }

        public async Task<bool> StillGoodAsync(string token) => await Tokens.FindAsync(token) is not null;

        public string Refusal()
        {
            lock (Logged) return Logged.Last(line => line.StartsWith("resume_failed", StringComparison.Ordinal)).Split("reason=")[1];
        }

        public ValueTask DisposeAsync() => server.DisposeAsync();
    }

    [Fact]
    public async Task A_resume_takes_the_lower_role()
    {
        await using var r = await Resumption.StartAsync();
        var token = await r.TokenOfAnOwnerAsync();
        var (viewer, viewersToken) = await r.AttachAsync("viewer");
        var hello = (await ResumeAsync(viewer, token))!;
        Assert.Equal(("viewer", false, false, true), (hello["role"], Bool(hello, "can_hijack"), Bool(hello, "hijacked_by_me"), Bool(hello, "resumed")));
        Assert.Null(r.State.HijackOwner);
        var renewed = hello["resume_token"]!.ToString()!;
        Assert.Equal((false, false, true), (await r.StillGoodAsync(token), await r.StillGoodAsync(viewersToken), await r.StillGoodAsync(renewed)));

        viewer.Abort();
        var (admin, _) = await r.AttachAsync("admin");
        hello = (await ResumeAsync(admin, renewed))!;
        Assert.Equal(("viewer", false), (hello["role"], Bool(hello, "can_hijack")));
        Assert.Equal("viewer", Assert.Single(r.State.Browsers).Value);
        await SendControlAsync(admin, "hijack_request");
        var refused = await ReceiveUntilAsync(admin, frame => Type(frame) == "error");
        Assert.Equal("Hijack requires admin role.", refused["message"]);
    }

    [Theory]
    [InlineData("admin", "admin", "admin")]
    [InlineData("admin", "operator", "operator")]
    [InlineData("admin", "viewer", "viewer")]
    [InlineData("operator", "admin", "operator")]
    [InlineData("operator", "operator", "operator")]
    [InlineData("operator", "viewer", "viewer")]
    [InlineData("viewer", "admin", "viewer")]
    [InlineData("viewer", "operator", "viewer")]
    [InlineData("viewer", "viewer", "viewer")]
    [InlineData("operator", "made up", "operator")]
    public void The_lower_role_is(string own, string brought, string role) =>
        Assert.Equal(role, UtermServer.LowerRole(own, brought));

    /// <summary>One that nobody can use is not used up, and the browser stays what it is.</summary>
    [Fact]
    public async Task A_token_is_of_one_session()
    {
        await using var r = await Resumption.StartAsync();
        var token = await r.TokenOfAnOwnerAsync();
        var (socket, own) = await r.AttachAsync("admin");

        r.Server.Deps.Registry.Upsert(new SessionDefinition { SessionId = "other", Visibility = "public" });
        r.Server.Hub.Conn.RegisterWorker("other", new RecordingWorker());
        using (var elsewhere = await r.Server.BrowserAsync(r.Server.Token("somebody", "admin"), "other"))
        {
            await DrainHandshakeAsync(elsewhere);
            Assert.Null(await ResumeAsync(elsewhere, token));
            Assert.Equal("token_invalid", r.Refusal());
        }

        Assert.True(r.Server.Deps.Registry.Delete("s"));
        Assert.Null(await ResumeAsync(socket, token));
        Assert.Equal("session_gone", r.Refusal());

        r.Server.Deps.Registry.Upsert(Resumption.Session());
        Assert.Null(await ResumeAsync(socket, token));
        Assert.Equal("session_gone", r.Refusal());
        Assert.Null(r.State.HijackOwner);
        Assert.Equal((true, true), (await r.StillGoodAsync(token), await r.StillGoodAsync(own)));

        await SendControlAsync(socket, "resume");
        Assert.Null(await ResumeAsync(socket, "made up"));
        Assert.Equal("token_invalid", r.Refusal());
        lock (r.Logged) Assert.Contains(r.Logged, line => line.EndsWith("reason=token_malformed", StringComparison.Ordinal));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task An_owner_who_comes_back_too_late_gets_the_role_at_most(bool allowed)
    {
        await using var r = await Resumption.StartAsync(allowed);
        var token = await r.TokenOfAnOwnerAsync();
        var (other, _) = await r.AttachAsync("admin");
        await r.HijackAsync(other);
        var holder = r.State.HijackOwner;
        var (socket, _) = await r.AttachAsync("admin");
        // The other browser stays, though nothing below speaks of its socket again.
        GC.Collect();
        GC.WaitForPendingFinalizers();
        var hello = await ResumeAsync(socket, token);
        Assert.Equal((allowed, !allowed), (hello is not null, await r.StillGoodAsync(token)));
        Assert.Same(holder, r.State.HijackOwner);
        if (hello is null)
        {
            Assert.Equal("competing_owner", r.Refusal());
        }
        else
        {
            Assert.Equal(("admin", true, false), (hello["role"], Bool(hello, "hijacked"), Bool(hello, "hijacked_by_me")));
        }
    }

    /// <summary>Whoever had it in between has let go of it.</summary>
    [Fact]
    public async Task A_hijack_that_is_free_again_is_taken_back_and_the_worker_paused()
    {
        await using var r = await Resumption.StartAsync();
        var token = await r.TokenOfAnOwnerAsync();
        var (other, _) = await r.AttachAsync("admin");
        await r.HijackAsync(other);
        await SendControlAsync(other, "hijack_release");
        await ReceiveUntilAsync(other, frame => Type(frame) == "hijack_state" && !Bool(frame, "hijacked"));
        var (socket, _) = await r.AttachAsync("admin");
        var hello = (await ResumeAsync(socket, token))!;
        Assert.Equal(("admin", true), (hello["role"], Bool(hello, "hijacked_by_me")));
        Assert.Equal(["pause", "resume", "pause", "resume", "pause"], r.Worker.Actions);
        Assert.Contains(
            r.State.Events,
            one => one["type"] is "hijack_acquired" && one["data"] is Dictionary<string, object?> data && data["owner"] is "dashboard_resume");
    }

    [Fact]
    public async Task An_open_session_has_no_hijack_to_miss()
    {
        await using var r = await Resumption.StartAsync();
        var token = await r.TokenOfAnOwnerAsync();
        r.State.InputMode = InputModes.Open;
        var (socket, _) = await r.AttachAsync("admin");
        var hello = (await ResumeAsync(socket, token))!;
        Assert.Equal(("admin", false), (hello["role"], Bool(hello, "hijacked")));
        Assert.Equal(["pause", "resume"], r.Worker.Actions);
    }

    /// <summary>A hijack whose worker cannot be paused is none, and the token stays for another try.</summary>
    [Fact]
    public async Task A_worker_that_cannot_be_paused_is_not_hijacked()
    {
        await using var r = await Resumption.StartAsync(allowStale: true);
        var token = await r.TokenOfAnOwnerAsync();
        var (socket, _) = await r.AttachAsync("admin");
        r.Worker.FailNextPause();
        Assert.Null(await ResumeAsync(socket, token));
        Assert.Equal("reclaim_failed", r.Refusal());
        Assert.Null(r.State.HijackOwner);
        Assert.True(await r.StillGoodAsync(token));
    }

    /// <summary>Of two browsers with the same token one is resumed, and the other gives back what it took.</summary>
    [Fact]
    public async Task A_token_used_by_another_meanwhile_brings_nothing()
    {
        await using var r = await Resumption.StartAsync(allowStale: true);
        var token = await r.TokenOfAnOwnerAsync();
        var (slow, _) = await r.AttachAsync("admin");
        var (quick, _) = await r.AttachAsync("admin");
        r.Worker.DelayNextPause();
        await SendControlAsync(slow, "resume", token);
        await r.Worker.PauseAttempted.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal("admin", (await ResumeAsync(quick, token))!["role"]);
        r.Worker.ReleasePause();
        await SendControlAsync(slow, "ping");
        Assert.DoesNotContain(
            await ReceiveThroughAsync(slow, frame => Type(frame) == "pong"), frame => Type(frame) == "hello");
        Assert.Equal("token_invalid", r.Refusal());
        Assert.Null(r.State.HijackOwner);
        Assert.Equal(["pause", "resume", "pause", "resume"], r.Worker.Actions);
        Assert.Equal(2, r.Tokens.Count);
    }

    /// <summary>A token that its browser still has open waits for that one to go, but not for ever.</summary>
    [Fact]
    public async Task A_token_in_use_brings_the_role_only()
    {
        await using var r = await Resumption.StartAsync();
        r.Server.Server.ResumeDetachTimeout = TimeSpan.FromMilliseconds(50);
        var (first, token) = await r.AttachAsync("admin");
        await r.HijackAsync(first);
        var (second, _) = await r.AttachAsync("admin");
        var hello = (await ResumeAsync(second, token))!;
        Assert.Equal((true, false), (Bool(hello, "hijacked"), Bool(hello, "hijacked_by_me")));
        lock (r.Logged) Assert.Contains("ws_browser_resume_detach_wait_timeout worker_id=s", r.Logged);

        // One's own token is nothing to wait for.
        r.Server.Server.ResumeDetachTimeout = TimeSpan.FromSeconds(30);
        hello = (await ResumeAsync(second, hello["resume_token"]!.ToString()!))!;
        Assert.True(Bool(hello, "resumed"));
    }
}
