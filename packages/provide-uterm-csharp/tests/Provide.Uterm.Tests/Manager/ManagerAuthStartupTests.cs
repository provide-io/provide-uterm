//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using Provide.Uterm.Manager;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Manager;

/// <summary>Without a token the manager only starts where nobody else can reach it (Python <c>manager.auth.setup_auth</c>).</summary>
public sealed class ManagerAuthStartupTests
{
    private const string Token = "UTERM_MANAGER_API_TOKEN";
    private const string OptOut = "UTERM_MANAGER_ALLOW_UNAUTHENTICATED";

    private static Func<string, string?> Env(params (string Name, string Value)[] set) =>
        name => set.Where(one => one.Name == name).Select(one => one.Value).FirstOrDefault();

    [Theory]
    [InlineData("0.0.0.0", "'0.0.0.0'")]
    [InlineData("0.0.0.1", "'0.0.0.1'")]
    [InlineData("10.0.0.5", "'10.0.0.5'")]
    [InlineData("example.com", "'example.com'")]
    [InlineData("::", "'::'")]
    [InlineData("127.0.0.2", "'127.0.0.2'")]
    [InlineData("it's", "\"it's\"")]
    [InlineData("+", "'+'")]
    [InlineData("", "''")]
    public async Task Where_others_can_reach_it_a_manager_without_a_token_does_not_start(string host, string quoted)
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Host = host, Port = FreePort(), AuthToken = "  " }))
        {
            Getenv = Env((Token, " \t"), (OptOut, "0")),
        };
        var refused = await Assert.ThrowsAsync<InvalidOperationException>(() => server.StartAsync());
        Assert.Equal(
            $"Manager API token is required when binding to a non-loopback host ({quoted}). Set the UTERM_MANAGER_API_TOKEN environment variable, bind to 127.0.0.1/localhost/::1, or set UTERM_MANAGER_ALLOW_UNAUTHENTICATED=1 to explicitly run unauthenticated.",
            refused.Message);
        Assert.Null(server.BaseAddress);
    }

    [Theory]
    [InlineData("127.0.0.1", null, "loopback_bind")]
    [InlineData(" LocalHost ", null, "loopback_bind")]
    [InlineData("::1", "no", "loopback_bind")]
    [InlineData("0.0.0.0", "1", "explicit_opt_out")]
    [InlineData("10.0.0.5", " TRUE ", "explicit_opt_out")]
    [InlineData("127.0.0.1", "yes", "explicit_opt_out")]
    public void It_starts_without_one_where_only_this_machine_or_nobody_minds(string host, string? optOut, string reason)
    {
        var said = new List<string>();
        var env = optOut is null ? Env() : Env((OptOut, optOut));
        Assert.Null(ManagerAuth.TokenFor(new ManagerConfig { Host = host }, env, said.Add));
        Assert.Equal([reason], said);
    }

    [Fact]
    public void A_token_lets_it_start_anywhere()
    {
        var said = new List<string>();
        Assert.Equal("sekrit", ManagerAuth.TokenFor(new ManagerConfig { Host = "0.0.0.0" }, Env((Token, " sekrit\n")), said.Add));
        Assert.Equal("given", ManagerAuth.TokenFor(new ManagerConfig { Host = "0.0.0.0", AuthToken = " given " }, Env((Token, "sekrit")), said.Add));
        Assert.Empty(said);
    }

    [Fact]
    public async Task The_token_of_the_environment_is_asked_for()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = FreePort() })) { Getenv = Env((Token, "sekrit")) };
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var without = await http.GetAsync(new Uri("/swarm/status", UriKind.Relative));
        Assert.Equal(HttpStatusCode.Unauthorized, without.StatusCode);
        http.DefaultRequestHeaders.Authorization = new("Bearer", "sekrit");
        using var with = await http.GetAsync(new Uri("/swarm/status", UriKind.Relative));
        Assert.Equal(HttpStatusCode.OK, with.StatusCode);
    }

    [Fact]
    public async Task The_commands_say_why_and_fail()
    {
        string[] args = ["--host", "0.0.0.0", "--port", "0"];
        var said = new StringWriter();
        Assert.Equal(1, ManagerHost.Run(args, Env(), said));
        Assert.Equal(1, await ManagerProgram.RunAsync(args, Env(), said));
        Assert.All(said.ToString().Split('\n', StringSplitOptions.RemoveEmptyEntries), line => Assert.StartsWith("Manager API token is required", line, StringComparison.Ordinal));
    }

    /// <summary>
    /// The rows of the reference. The address is the one that is listened on however it was
    /// given: the server takes it from its configuration when it starts, also one that a
    /// program changed after it made the manager.
    /// </summary>
    [Fact]
    public async Task A_manager_starts_where_the_reference_starts()
    {
        foreach (var row in Rows("manager_auth_golden.json", "starts", 20))
        {
            (string, string)[] set =
                [.. new[] { (Token, Text(row, "token")), (OptOut, Text(row, "allow_unauthenticated")) }.Where(one => one.Item2 is not null).Select(one => (one.Item1, one.Item2!))];
            var config = new ManagerConfig { Port = FreePort() };
            var manager = new AgentManager(config);
            config.Host = Text(row, "host")!;
            string start;
            try
            {
                start = ManagerAuth.TokenFor(config, Env(set)) is null ? "open" : "authenticated";
            }
            catch (InvalidOperationException)
            {
                start = "refused";
                await using var server = new ManagerServer(manager) { Getenv = Env(set) };
                await Assert.ThrowsAsync<InvalidOperationException>(() => server.StartAsync());
                Assert.Null(server.BaseAddress);
            }

            Assert.Equal((Text(row, "name"), Text(row, "start")), (Text(row, "name"), start));
        }
    }
}

public sealed class ManagerAuthListeningTests
{
    [Fact]
    public void The_shipping_command_serves_until_cancelled()
    {
        var port = FreePort();
        var before = ManagerProgram.WaitForCancel;
        try
        {
            ManagerProgram.WaitForCancel = () =>
            {
                using var http = new HttpClient { BaseAddress = new Uri($"http://127.0.0.1:{port}") };
                using var request = new HttpRequestMessage(HttpMethod.Get, "/health");
                using var response = http.Send(request);
                Assert.Equal(HttpStatusCode.OK, response.StatusCode);
            };
            Assert.Equal(0, ManagerHost.Run(["--port", port.ToString()], _ => null, TextWriter.Null));
        }
        finally { ManagerProgram.WaitForCancel = before; }
    }

    [Fact]
    public async Task Foreign_pages_and_large_bodies_are_refused_before_processing()
    {
        await using var server = new ManagerServer(new AgentManager(new ManagerConfig { Port = FreePort() }));
        await server.StartAsync();
        using var http = new HttpClient { BaseAddress = new Uri(server.BaseAddress!) };
        using var foreign = new HttpRequestMessage(HttpMethod.Get, "/health");
        foreign.Headers.Add("Origin", "https://foreign.invalid");
        using var result = await http.SendAsync(foreign);
        Assert.Equal(HttpStatusCode.Forbidden, result.StatusCode);
        using var huge = new ByteArrayContent(new byte[Provide.Uterm.Server.RequestBodyLimit.MaxBodyBytes + 1]);
        using var refused = await http.PostAsync("/swarm/agents", huge);
        Assert.Equal(413, (int)refused.StatusCode);
    }
}
