//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using Provide.Uterm.Defaults;
using Provide.Uterm.Gui;
using Provide.Uterm.Hub;
using Provide.Uterm.Server;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Vnc;

/// <summary>
/// Which address a console is dialled at, against the vnc_upstream section of
/// testdata/security_connectors_golden.json, a copy of the TypeScript corpus that
/// gen_security_connectors_golden.py records from Python.
/// </summary>
public sealed class VncUpstreamGoldenTests
{
    private sealed class SilentWorker : IWorkerWs
    {
        public Task SendTextAsync(string payload, CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    private static async Task AddTargetsAsync(C100Server s, JsonElement section)
    {
        foreach (var target in section.GetProperty("targets").EnumerateArray())
        {
            await s.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new GraphicalTargetDefinition
            {
                TargetId = target.GetProperty("target_id").GetString()!,
                TenantId = target.GetProperty("tenant_id").GetString()!,
                Protocol = target.GetProperty("protocol").GetString()!,
                Endpoint = target.TryGetProperty("endpoint", out var endpoint) ? endpoint.GetString() : null,
            });
        }
    }

    private static async Task LeaseAsync(C100Server s, string hijackId, string? holder)
    {
        s.Hub.Conn.RegisterWorker(C100Server.Session, new SilentWorker());
        s.Hub.Router.SetInputMode(C100Server.Session, "hijack");
        var (acquired, why) = await s.Hub.TryAcquireRestHijackAsync(
            C100Server.Session, "op", 600, hijackId, s.Hub.Clock.Monotonic(), acquiredBy: holder);
        Assert.True(acquired, why);
    }

    [Fact]
    public async Task Only_the_callers_own_target_is_dialled_and_only_at_the_address_that_was_checked()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var section = golden.RootElement.GetProperty("vnc_upstream");
        var cases = section.GetProperty("cases").EnumerateArray().ToList();
        Assert.Equal(15, cases.Count);

        await using var s = await C100Server.StartAsync();
        await AddTargetsAsync(s, section);
        var hijackId = Guid.NewGuid().ToString();
        await LeaseAsync(s, hijackId, holder: null);

        // Every address offered to the dialler is recorded, and none is reached.
        var dialled = new List<string>();
        s.Server.RfbDialer = (addresses, port, _) =>
        {
            dialled.AddRange(addresses.Select(a => $"{a}:{port}"));
            throw new SocketException((int)SocketError.ConnectionRefused);
        };

        // The guard's answer is the only one there is: a second lookup gets another.
        var resolver = section.GetProperty("resolver");
        var asked = new HashSet<string>();
        var saved = EgressGuard.ResolveHostAsync;
        EgressGuard.ResolveHostAsync = (host, _) => Task.FromResult(asked.Add(host)
            ? resolver.GetProperty(host).EnumerateArray().Select(a => IPAddress.Parse(a.GetString()!)).ToArray()
            : [IPAddress.Parse("169.254.169.254")]);
        try
        {
            foreach (var row in cases)
            {
                var name = row.GetRawText();
                s.Config.Security.BlockPrivateConnectorTargets = row.GetProperty("block_private").GetBoolean();
                var id = row.GetProperty("target_id").GetString();
                s.Deps.Registry.PatchSession(C100Server.Session, session => session.TenantId = row.GetProperty("tenant").GetString());
                var token = s.TokenFor("admin", row.GetProperty("tenant").GetString(), "admin");
                using var http = s.Http(token);
                var expected = row.GetProperty("dialled").GetString() is { } address ? new[] { address } : [];

                asked.Clear();
                dialled.Clear();
                var end = await VncDoorTests.KnockAsync(
                    s.BaseUrl, $"/worker/{C100Server.Session}/hijack/{hijackId}/gui/vnc?target_id={id}", ("Authorization", "Bearer " + token));
                Assert.Equal((name, string.Join(',', expected)), (name, string.Join(',', dialled)));
                Assert.Equal((name, (1013, "upstream unavailable")), (name, end));

                // Attaching for screenshots dials the same way; a memory target attaches without dialling.
                asked.Clear();
                dialled.Clear();
                using var attach = await http.PostAsync(
                    $"/worker/{C100Server.Session}/gui/attach", C100Server.Json(new { target_id = id }));
                Assert.Equal((name, string.Join(',', expected)), (name, string.Join(',', dialled)));
                Assert.Equal((name, expected.Length == 1), (name, attach.StatusCode == HttpStatusCode.BadGateway));
            }
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }
    }

    [Fact]
    public async Task Attaching_dials_every_checked_address_and_no_other()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var section = golden.RootElement.GetProperty("vnc_upstream");
        var cases = golden.RootElement.GetProperty("gui_attach").EnumerateArray().ToList();
        Assert.Equal(9, cases.Count);

        await using var s = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].TenantId = "acme" });
        await AddTargetsAsync(s, section);
        var dialled = new List<string>();
        s.Server.RfbDialer = (addresses, port, _) =>
        {
            dialled.AddRange(addresses.Select(a => $"{a}:{port}"));
            throw new SocketException((int)SocketError.ConnectionRefused);
        };
        var resolver = section.GetProperty("resolver");
        var saved = EgressGuard.ResolveHostAsync;
        EgressGuard.ResolveHostAsync = (host, _) => Task.FromResult(
            resolver.GetProperty(host).EnumerateArray().Select(a => IPAddress.Parse(a.GetString()!)).ToArray());
        try
        {
            using var http = s.Http(s.TokenFor("admin", "acme", "admin"));
            foreach (var row in cases)
            {
                dialled.Clear();
                s.Config.Security.BlockPrivateConnectorTargets = row.GetProperty("block_private").GetBoolean();
                using var attach = await http.PostAsync(
                    $"/worker/{C100Server.Session}/gui/attach",
                    C100Server.Json(new { target_id = row.GetProperty("target_id").GetString() }));
                Assert.Equal(
                    (row.GetRawText(), row.GetProperty("status").GetInt32(), string.Join(',', row.GetProperty("dialled").EnumerateArray())),
                    (row.GetRawText(), (int)attach.StatusCode, string.Join(',', dialled)));
            }
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }
    }

    [Fact]
    public async Task Only_the_principal_that_holds_the_lease_sees_or_drives_the_console()
    {
        using var golden = JsonDocument.Parse(
            await File.ReadAllTextAsync(TestData.PathTo("security_connectors_golden.json")));
        var cases = golden.RootElement.GetProperty("gui_lease").EnumerateArray().ToList();
        Assert.Equal(6, cases.Count);
        foreach (var row in cases)
        {
            await using var s = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].TenantId = "acme" });
            var hijackId = Guid.NewGuid().ToString();
            await LeaseAsync(s, hijackId, row.GetProperty("acquired_by").GetString());
            s.Hub.Registry.Get(C100Server.Session)!.GraphicalSession = new MemoryGraphicalSession(2, 2);
            var caller = row.GetProperty("caller").GetString();
            using var http = s.Http(caller is null ? null : s.TokenFor(caller, "acme", "admin"));
            foreach (var route in row.GetProperty("status").EnumerateObject())
            {
                var url = $"/worker/{C100Server.Session}/hijack/{hijackId}/gui/{route.Name}";
                using var response = route.Name == "screenshot"
                    ? await http.GetAsync(url)
                    : await http.PostAsync(url, C100Server.Json(new { }));

                // The recorder calls the handler; here a request without a principal does not get that far.
                var expected = caller is null ? HttpStatusCode.Unauthorized : (HttpStatusCode)route.Value.GetInt32();
                Assert.Equal((row.GetRawText(), route.Name, expected), (row.GetRawText(), route.Name, response.StatusCode));
            }
        }
    }

    /// <summary>One that is connected to and then says nothing, or cannot be reached at all, is not waited for.</summary>
    [Fact]
    public async Task A_console_that_does_not_answer_in_time_is_given_up()
    {
        using var silent = new TcpListener(IPAddress.Loopback, 0);
        silent.Start();
        await using var s = await C100Server.StartAsync(new() { Configure = config => config.Sessions[^1].TenantId = "acme" });
        Assert.Equal(TimeSpan.FromSeconds(TerminalDefaults.ConsoleHandshakeS), s.Server.ConsoleHandshakeTimeout);
        s.Server.ConsoleHandshakeTimeout = TimeSpan.FromMilliseconds(200);
        await s.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new GraphicalTargetDefinition
        {
            TargetId = "silent", TenantId = "acme", Protocol = GraphicalTargetConstants.ProtocolRfb, Endpoint = $"rfb://{silent.LocalEndpoint}",
        });
        var token = s.TokenFor("admin", "acme", "admin");
        using var http = s.Http(token);
        Task<HttpResponseMessage> AttachAsync(string target) =>
            http.PostAsync($"/worker/{C100Server.Session}/gui/attach", C100Server.Json(new { target_id = target })).WaitAsync(TimeSpan.FromSeconds(10));
        async Task GivenUpAsync(string target)
        {
            using var attach = await AttachAsync(target);
            Assert.Equal(
                (HttpStatusCode.BadGateway, """{"error":"gui handshake failed: the console did not complete the handshake"}"""),
                (attach.StatusCode, await attach.Content.ReadAsStringAsync()));
        }

        await GivenUpAsync("silent");

        s.Server.RfbDialer = async (_, _, given) =>
        {
            await Task.Delay(Timeout.Infinite, given);
            return new TcpClient();
        };
        await GivenUpAsync("silent");
        await s.Deps.GraphicalTargets.CreateAsync(GraphicalTargetScope.System(), new GraphicalTargetDefinition
        {
            TargetId = "named", TenantId = "acme", Protocol = GraphicalTargetConstants.ProtocolRfb, Endpoint = "rfb://slow.example:5900",
        });
        var saved = EgressGuard.ResolveHostAsync;
        EgressGuard.ResolveHostAsync = async (_, given) =>
        {
            await Task.Delay(Timeout.Infinite, given);
            return [];
        };
        try
        {
            // To find out where it is belongs to the time it has.
            await GivenUpAsync("named");
        }
        finally
        {
            EgressGuard.ResolveHostAsync = saved;
        }

        var hijackId = Guid.NewGuid().ToString();
        await LeaseAsync(s, hijackId, holder: null);
        var end = await VncDoorTests.KnockAsync(
            s.BaseUrl, $"/worker/{C100Server.Session}/hijack/{hijackId}/gui/vnc?target_id=silent", ("Authorization", "Bearer " + token));
        Assert.Equal((1013, "upstream unavailable"), end);
    }

    [Fact]
    public async Task An_address_that_refuses_gives_way_to_the_next_one_checked()
    {
        await using var console = new FakeRfbServer();
        await using var s = await C100Server.StartAsync();
        using var tcp = await s.Server.RfbDialer([IPAddress.IPv6Loopback, IPAddress.Loopback], console.Port, default);
        Assert.Equal(IPAddress.Loopback, ((IPEndPoint)tcp.Client.RemoteEndPoint!).Address.MapToIPv4());
        await Assert.ThrowsAnyAsync<SocketException>(
            () => s.Server.RfbDialer([IPAddress.Loopback], FreePort(), default));
    }
}
