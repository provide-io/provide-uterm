//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using Provide.Uterm.Cli;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.ServerAuth;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.Tunnel;

namespace Provide.Uterm.Tests.Server;

/// <summary>What the corpus <c>withdrawn</c> does not show: the sockets themselves, and time.</summary>
public sealed class OpenDoorsTests
{
    private const string Session = C100Server.Session;
    private const string EveryWorkers = "the-token-of-every-worker"; // pragma: allowlist secret
    private static readonly TimeSpan Soon = TimeSpan.FromSeconds(20);

    private static Task<C100Server> StartAsync() => C100Server.StartAsync(new()
    {
        Configure = config => config.Auth.WorkerBearerToken = EveryWorkers,
        Deps = (config, hub) =>
        {
            var tunnels = new MemoryTunnelStore();
            tunnels.PutToken(Session, Tokens());
            return C100Server.Default(config, hub, tunnels: tunnels);
        },
    });

    private static TokenRecord Tokens(string worker = "run", double lasts = 600) => new()
    {
        TunnelType = "terminal",
        ExpiresAt = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0 + lasts,
        WorkerTokenHash = TunnelTokens.HashToken(worker),
        ShareTokenHash = TunnelTokens.HashToken("watch"),
    };

    private static async Task<ClientWebSocket> AgentAsync(C100Server server, string token = "run")
    {
        var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization", "Bearer " + token);
        await socket.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/tunnel/{Session}"), CancellationToken.None);
        await UntilAsync(() => server.Hub.Registry.Get(Session)?.WorkerWs is not null);
        return socket;
    }

    private static async Task UntilAsync(Func<bool> so)
    {
        using var limit = new CancellationTokenSource(Soon);
        while (!so()) await Task.Delay(5, limit.Token);
    }

    private static async Task<(int?, string?)> ClosedAsync(ClientWebSocket socket)
    {
        while (await C100Server.NextMessageAsync(socket) is not null)
        {
            // What was on its way before.
        }

        return ((int?)socket.CloseStatus, socket.CloseStatusDescription);
    }

    [Theory]
    [InlineData("rotate")]
    [InlineData("revoke")]
    public async Task An_agent_is_ended_at_once_when_the_token_of_its_tunnel_is_taken_back(string how)
    {
        await using var server = await StartAsync();
        using var agent = await AgentAsync(server);
        using var admin = server.Http(server.AdminToken);
        using var answer = how == "rotate"
            ? await admin.PostAsync($"/api/tunnels/{Session}/tokens/rotate", null)
            : await admin.DeleteAsync($"/api/tunnels/{Session}/tokens");
        Assert.True(answer.IsSuccessStatusCode);
        Assert.Equal((4410, "the token of this tunnel is no longer valid"), await ClosedAsync(agent));
        await UntilAsync(() => server.Hub.Registry.Get(Session)?.WorkerWs is null);
    }

    [Fact]
    public async Task An_agent_with_every_workers_token_is_never_ended()
    {
        await using var server = await StartAsync();
        using var agent = await AgentAsync(server, EveryWorkers);
        Assert.Empty(server.Server.OpenVisits.Of(Session));
        using var admin = server.Http(server.AdminToken);
        using var answer = await admin.DeleteAsync($"/api/tunnels/{Session}/tokens");
        Assert.True(answer.IsSuccessStatusCode);
        Assert.NotNull(server.Hub.Registry.Get(Session)?.WorkerWs);
        Assert.Equal(WebSocketState.Open, agent.State);
    }

    /// <summary>The end of its token lets no new agent in; the one that is there stays, and its token with it.</summary>
    [Fact]
    public async Task An_agent_outlasts_its_token_until_that_is_taken_back()
    {
        await using var server = await StartAsync();
        var tunnels = server.Deps.TunnelStore!;
        using var agent = await AgentAsync(server);
        tunnels.PutToken(Session, Tokens(lasts: -1));
        server.Server.ForgetEndedTunnelTokens();
        server.Server.OpenVisits.SessionChanged(Session);
        await server.Server.OpenVisits.SettleAsync(Assert.Single(server.Server.OpenVisits.Of(Session)));
        Assert.Equal(WebSocketState.Open, agent.State);
        await Assert.ThrowsAsync<WebSocketException>(() => AgentAsync(server));

        await agent.CloseAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
        await UntilAsync(() => server.Server.OpenVisits.All.Count == 0);
        Assert.NotNull(tunnels.GetToken(Session));
        server.Server.ForgetEndedTunnelTokens();
        Assert.Null(tunnels.GetToken(Session));
    }

    /// <summary>Nothing happens but that time goes by.</summary>
    [Fact]
    public async Task A_link_that_runs_out_closes_what_it_opened()
    {
        await using var server = await StartAsync();
        server.Deps.TunnelStore!.PutToken(Session, Tokens(lasts: 2));
        using var viewer = new ClientWebSocket();
        viewer.Options.SetRequestHeader("Cookie", $"uterm_tunnel_{Session}=watch");
        await viewer.ConnectAsync(new Uri($"ws{server.BaseUrl[4..]}/ws/browser/{Session}/term"), CancellationToken.None);
        Assert.Equal((4410, "viewer access revoked"), await ClosedAsync(viewer));
    }

    /// <summary>What still comes from whoever was ended is read by nobody, and holds nothing up.</summary>
    [Fact]
    public async Task Whoever_goes_on_sending_is_closed_all_the_same()
    {
        await using var server = await StartAsync();
        using var agent = await AgentAsync(server);
        await UntilAsync(() => server.Server.OpenVisits.Of(Session).Single().Watch is not null);
        server.Deps.TunnelStore!.DeleteToken(Session);
        server.Server.OpenVisits.SessionChanged(Session);
        for (var i = 0; i < 3; i++)
        {
            await agent.SendAsync(new byte[] { 1, 0, 65 }, WebSocketMessageType.Binary, true, CancellationToken.None);
        }

        Assert.Equal((4410, "the token of this tunnel is no longer valid"), await ClosedAsync(agent));
        await agent.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, "", CancellationToken.None);
        await UntilAsync(() => server.Server.OpenVisits.All.Count == 0);
    }

    [Fact]
    public void A_guarded_socket_speaks_what_the_socket_behind_it_speaks()
    {
        using var inner = WebSocket.CreateFromStream(new MemoryStream(), isServer: true, "uterm", Timeout.InfiniteTimeSpan);
        using var guarded = new GuardedSocket(inner, new("s", Door.Terminal), new(new Judge(), new RealClock(), static (_, _) => { }));
        Assert.Equal(("uterm", WebSocketState.Open), (guarded.SubProtocol, guarded.State));
    }

    // -- the commands of the agent ----------------------------------------------------------

    [Theory]
    [InlineData("share", " the token\u001b[2J is no good ", ": the token[2J is no good")]
    [InlineData("tunnel", "", "")]
    public async Task A_command_says_that_the_server_has_ended_its_tunnel(string command, string why, string says)
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        var (said, waits) = (new StringWriter(), new ManualResetEventSlim());
        var before = Root.WaitForCancel;
        Root.WaitForCancel = waits.Wait;
        try
        {
            string[] args = [command, "--url", $"ws{server.BaseUrl[4..]}/tunnel/{Session}", "--token", "run", "--command", "sleep 60"];
            var code = Task.Run(() => Root.Execute(args, new StringWriter(), said));
            await UntilAsync(() => server.Server.OpenVisits.Of(Session).SingleOrDefault()?.Watch is not null);
            Assert.Single(server.Server.OpenVisits.Of(Session)).Finish(End.Tunnel with { Reason = why });
            Assert.Equal(1, await code.WaitAsync(Soon));
            Assert.Equal("error: the server has ended the tunnel" + says + Environment.NewLine, said.ToString());
        }
        finally
        {
            waits.Set();
            Root.WaitForCancel = before;
        }
    }

    [Fact]
    public async Task What_a_program_no_longer_reads_ends_no_tunnel()
    {
        if (OperatingSystem.IsWindows()) return;
        await using var server = await StartAsync();
        await using var tunnel = new Uterm.TunnelClient.Client($"ws{server.BaseUrl[4..]}/tunnel/{Session}", "run");
        await tunnel.ConnectAsync();
        await using var share = new Uterm.TunnelClient.PtyShareSession("true");
        await share.StartAsync(tunnel);
        await share.Ended.WaitAsync(Soon);
        await UntilAsync(() => server.Hub.Registry.Get(Session)?.WorkerWs is not null);
        for (var i = 0; i < 3; i++) await server.Hub.Conn.SendWorkerAsync(Session, new() { ["type"] = "input", ["data"] = "x" }, CancellationToken.None);
        Assert.False(share.TunnelEnded.IsCompleted);
        Assert.Single(server.Server.OpenVisits.Of(Session)).Finish(End.Tunnel);
        await share.TunnelEnded.WaitAsync(Soon);
        Assert.Equal(End.Tunnel.Reason, tunnel.WhyEnded);
    }

    // -- whoever judges ---------------------------------------------------------------------

    private sealed class Judge : IJudge
    {
        internal Func<End?> Verdict { get; set; } = () => null;

        public bool LetIn(Visit visit) => true;

        public bool Lost(Visit visit) => false;

        public bool CutOff(Visit visit) => false;

        public double GoodForSeconds(Visit visit) => 0.02;

        public Task<End?> JudgeAsync(Visit visit) => Task.FromResult(Verdict());
    }

    [Fact]
    public async Task Without_an_answer_it_goes_on_for_five_minutes_and_ends_then()
    {
        var (clock, said) = (new ManualClock(), new List<string>());
        var visits = new Visits(new Judge { Verdict = () => throw new NoAnswerException("may_read") }, clock, (_, line) => said.Add(line));
        var (visit, patience) = (new Visit("s", Door.Console), new Patience(clock));
        await visits.LookAsync(visit, patience);
        clock.SetMonotonic(299);
        await visits.LookAsync(visit, patience);
        Assert.Null(visit.End);
        clock.SetMonotonic(300);
        await visits.LookAsync(visit, patience);
        Assert.Equal(End.Unanswered, visit.End);
        Assert.Equal("withdrawal_no_answer session_id=s door=Console error=NoAnswerException again_in_s=1", said[0]);
        Assert.Equal(3, said.Count);
    }

    [Fact]
    public async Task A_change_while_it_is_decided_is_judged_by_before_anything_is_said()
    {
        var visits = new Visits(new Judge { Verdict = () => End.Changed }, new RealClock(), static (_, _) => { });
        var visit = visits.Open(new Visit("s", Door.Reader));
        visits.SessionChanged("s");
        Assert.Null(visit.End);
        await visits.SettleAsync(visit);
        Assert.Equal(End.Changed, visit.End);
        Assert.False(visit.Finish(End.Link));
        Assert.Null(visit.Watch);
    }

    [Fact]
    public async Task Whatever_is_open_is_judged_again_and_again_until_it_is_gone()
    {
        var (asked, gone) = (0, false);
        var judge = new Judge { Verdict = () => asked++ < 0 ? End.Changed : null };
        var visits = new Visits(judge, new RealClock(), static (_, _) => { });
        var visit = visits.Open(new Visit("s", Door.Lease) { IsGone = () => Volatile.Read(ref gone) });
        await visits.SettleAsync(visit);
        await UntilAsync(() => Volatile.Read(ref asked) > 2);
        Volatile.Write(ref gone, true);
        await visit.Watch!.WaitAsync(Soon);
        Assert.Empty(visits.All);
        Assert.Null(visit.End);
    }

    /// <summary>An identity provider may call somebody so, who has no key of this server.</summary>
    [Fact]
    public async Task Somebody_named_like_a_key_has_none_to_lose()
    {
        var session = new SessionDefinition { SessionId = "s", Owner = "apikey:me", Visibility = "private" };
        var judge = new SessionJudge(new AuthorizationService(), _ => session, (_, _) => default, new(), new(), new RealClock());
        var visit = new Visit("s", Door.Reader)
        {
            Grounds = new() { Principal = new() { SubjectId = "apikey:me", Roles = StringSet.Of("operator"), Scopes = StringSet.Of("*") } },
        };
        Assert.False(judge.Lost(visit));
        Assert.Equal(double.PositiveInfinity, judge.GoodForSeconds(visit));
        Assert.Null(await judge.JudgeAsync(visit));
    }
}
