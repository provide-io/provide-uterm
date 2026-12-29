//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.Cli;

/// <summary><c>uterm tunnel</c>, and whose turn it is on the one stream that a tunnel has.</summary>
[Collection("UTERM_TEST_MODE")]
public sealed class CliTunnelTests
{
    private const byte Tcp = TunnelProtocol.ChannelTcp;

    private static async Task UntilAsync(Func<bool> isSo)
    {
        using var limit = new CancellationTokenSource(RunningCommand.Soon);
        while (!isSo()) await Task.Delay(5, limit.Token);
    }

    // --- the command ---

    [Fact]
    public async Task A_connection_goes_both_ways_until_the_command_is_stopped()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        var port = FreePort();
        await using var command = new RunningCommand("tunnel", $"{port}", "-s", desk.Url, "--token", "t");
        await command.SaysAsync("Press Ctrl+C to stop.");
        Assert.Equal($"Tunneling localhost:{port}...\n  Share: https://uterm.example/s/t-1\n\nConnected. Press Ctrl+C to stop.\n", command.Out);
        var (body, _, agent) = Assert.Single(desk.Asked);
        Assert.Equal((JsonOf(port), "uterm-tunnel/1.0"), (body.GetRawText(), agent));

        var far = await desk.Opened;
        await far.UntilAsync(one => one.Said(TunnelProtocol.ChannelControl) == $$"""{"type":"open","channel":2,"tunnel_type":"tcp","local_port":{{port}}}""");
        using var client = new TcpClient();
        await client.ConnectAsync(IPAddress.Loopback, port);
        await client.GetStream().WriteAsync("ping"u8.ToArray());
        await far.UntilAsync(one => one.Said(Tcp) == "ping");
        await far.SendAsync(Tcp, "pong");
        var buffer = new byte[16];
        Assert.Equal("pong", Encoding.UTF8.GetString(buffer, 0, await client.GetStream().ReadAsync(buffer)));
        command.Stop();
        Assert.Equal((0, ""), await StatusOf(command));
        await Assert.ThrowsAnyAsync<IOException>(async () => { if (await client.GetStream().ReadAsync(buffer) == 0) throw new IOException("ended"); });
    }

    private static string JsonOf(int port) => $$"""{"tunnel_type":"tcp","display_name":"tcp:{{port}}","local_port":{{port}}}""";

    private static async Task<(int, string)> StatusOf(RunningCommand command)
    {
        var (status, _, errors) = await command.EndAsync(TimeSpan.FromSeconds(5));
        return (status, errors);
    }

    [Fact]
    public async Task It_ends_when_the_tunnel_does_and_says_no_link_that_there_is_not()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        desk.Tunnel.Remove("share_url");
        await using var command = new RunningCommand("tunnel", $"{FreePort()}", "-s", desk.Url, "--token", "t", "--display-name", "api");
        await command.SaysAsync("Press Ctrl+C to stop.");
        Assert.DoesNotContain("Share", command.Out, StringComparison.Ordinal);
        Assert.Equal("api", Assert.Single(desk.Asked).Body.GetProperty("display_name").GetString());
        await (await desk.Opened).CloseAsync("enough");
        Assert.Equal((1, "error: the server has ended the tunnel: enough\n"), await StatusOf(command));
    }

    [Fact]
    public async Task For_a_port_that_somebody_has_there_is_no_tunnel()
    {
        await using var desk = await TunnelDesk.OpenAsync();
        using var taken = new TcpListener(IPAddress.Loopback, 0);
        taken.Start();
        var (status, said, errors) = RunningCommand.Until("Press", "tunnel", $"{((IPEndPoint)taken.LocalEndpoint).Port}", "-s", desk.Url);
        Assert.Equal((1, ""), (status, said));
        Assert.StartsWith("error: ", errors, StringComparison.Ordinal);
        Assert.Empty(desk.Asked);
    }

    // --- the turns ---

    /// <summary>A connection to a forwarded port, which can be read whatever became of it.</summary>
    private sealed class Near(TcpClient client) : IDisposable
    {
        internal Socket Socket { get; } = client.Client;

        internal NetworkStream Stream { get; } = client.GetStream();

        public void Dispose() => client.Dispose();
    }

    /// <summary>A forwarded port, and the far end of its tunnel.</summary>
    private sealed class Forwarded : IAsyncDisposable
    {
        private readonly TunnelDesk _desk;
        private readonly Uterm.TunnelClient.Client _tunnel;
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly CancellationTokenSource _stop = new();
        private readonly List<Near> _clients = [];

        private Forwarded(TunnelDesk desk, Uterm.TunnelClient.Client tunnel) => (_desk, _tunnel) = (desk, tunnel);

        internal TunnelDesk.Far Far { get; private set; } = null!;

        internal Task Running { get; private set; } = Task.CompletedTask;

        internal static async Task<Forwarded> StartAsync(double linger = 5, double toTakeIn = 30)
        {
            var desk = await TunnelDesk.OpenAsync();
            var tunnel = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1");
            await tunnel.ConnectAsync();
            var one = new Forwarded(desk, tunnel) { Far = await desk.Opened };
            one._listener.Start();
            one.Running = new TcpForward(tunnel) { Linger = TimeSpan.FromSeconds(linger), ToTakeIn = TimeSpan.FromSeconds(toTakeIn) }.RunAsync(one._listener, 80, one._stop.Token);
            return one;
        }

        internal async Task<Near> DialAsync()
        {
            var client = new TcpClient();
            await client.ConnectAsync(IPAddress.Loopback, ((IPEndPoint)_listener.LocalEndpoint).Port);
            _clients.Add(new Near(client));
            return _clients[^1];
        }

        internal string Said => Far.Said(Tcp);

        internal Task UntilSaidAsync(string what) => Far.UntilAsync(one => one.Said(Tcp) == what);

        /// <summary>How often it was said that a connection has said its last.</summary>
        internal int Lasts => Far.Frames.Count(one => one is { Channel: Tcp, IsEof: true });

        internal Task StopAsync() => _stop.CancelAsync();

        public async ValueTask DisposeAsync()
        {
            await StopAsync();
            await Running.WaitAsync(RunningCommand.Soon);
            foreach (var one in _clients) one.Dispose();
            _listener.Dispose();
            await _tunnel.DisposeAsync();
            await _desk.DisposeAsync();
            _stop.Dispose();
        }
    }

    private static Task SayAsync(Near client, string text) => client.Stream.WriteAsync(Encoding.UTF8.GetBytes(text)).AsTask();

    private static async Task<string> HearAsync(Near client, int length)
    {
        var buffer = new byte[length];
        await client.Stream.ReadExactlyAsync(buffer).AsTask().WaitAsync(RunningCommand.Soon);
        return Encoding.UTF8.GetString(buffer);
    }

    /// <summary>What is left to hear until it ends, however that is.</summary>
    private static async Task<string> RestAsync(Near client)
    {
        using var held = new MemoryStream();
        try
        {
            await client.Stream.CopyToAsync(held).WaitAsync(RunningCommand.Soon);
        }
        catch (IOException)
        {
            // Broken off.
        }

        return Encoding.UTF8.GetString(held.ToArray());
    }

    [Fact]
    public async Task Connections_have_their_turns_and_get_nothing_that_was_for_another()
    {
        await using var one = await Forwarded.StartAsync();
        var first = await one.DialAsync();
        await SayAsync(first, "1");
        await one.UntilSaidAsync("1");
        var second = await one.DialAsync();
        await SayAsync(second, "2");
        await one.Far.SendAsync(TunnelProtocol.ChannelData, "of another kind");
        await one.Far.SendAsync([Tcp]);
        await one.Far.SendAsync(Tcp, "for the first");
        Assert.Equal("for the first", await HearAsync(first, 13));
        Assert.Equal("1", one.Said);
        await one.Far.SendAsync(Tcp, "", TunnelProtocol.FlagEof);
        await one.UntilSaidAsync("12");
        // What the far end has ended says nothing any more.
        await first.Stream.WriteAsync("late"u8.ToArray());
        await one.Far.SendAsync(Tcp, "for the second");
        Assert.Equal("for the second", await HearAsync(second, 14));
        Assert.Equal("", await RestAsync(first));
        Assert.Equal("12", one.Said);
        second.Socket.Shutdown(SocketShutdown.Send);
        await UntilAsync(() => one.Lasts == 1);
        await one.Far.SendAsync(Tcp, "", TunnelProtocol.FlagEof);
        Assert.Equal("", await RestAsync(second));

        // Nobody is there.
        await one.Far.SendAsync(Tcp, "late as well");
        await Task.Delay(100);
        var third = await one.DialAsync();
        await SayAsync(third, "3");
        await one.UntilSaidAsync("123");
        Assert.Equal(0, third.Socket.Available);
    }

    [Fact]
    public async Task A_far_end_that_is_silent_after_the_last_word_is_not_waited_for()
    {
        await using var one = await Forwarded.StartAsync(linger: 0.4);
        var first = await one.DialAsync();
        await SayAsync(first, "1");
        first.Socket.Shutdown(SocketShutdown.Send);
        await UntilAsync(() => one.Lasts == 1);
        // Each word is a reason to wait for another.
        for (var i = 0; i < 4; i++)
        {
            await Task.Delay(200);
            await one.Far.SendAsync(Tcp, "x");
        }

        Assert.Equal("xxxx", await RestAsync(first));
        await SayAsync(await one.DialAsync(), "2");
        await one.UntilSaidAsync("12");
    }

    [Fact]
    public async Task One_may_break_or_be_gone_before_its_turn()
    {
        await using var one = await Forwarded.StartAsync(linger: 0.2);
        var first = await one.DialAsync();
        await SayAsync(first, "1");
        await one.UntilSaidAsync("1");
        var second = await one.DialAsync();
        second.Dispose();
        first.Socket.LingerState = new LingerOption(true, 0);
        first.Dispose();
        await UntilAsync(() => one.Lasts == 2);
        await SayAsync(await one.DialAsync(), "3");
        await one.UntilSaidAsync("13");
    }

    [Fact]
    public async Task One_that_takes_nothing_in_is_given_up_and_a_slow_one_is_not()
    {
        await using var one = await Forwarded.StartAsync(toTakeIn: 1);
        var part = new string('x', 500_000);
        var quick = await one.DialAsync();
        await SayAsync(quick, "1");
        await one.UntilSaidAsync("1");
        var sending = Task.Run(async () =>
        {
            for (var i = 0; i < 20; i++) await one.Far.SendAsync(Tcp, part);
            await one.Far.SendAsync(Tcp, "", TunnelProtocol.FlagEof);
        });
        Assert.Equal(20 * part.Length, (await RestAsync(quick)).Length);
        await sending;

        var stuck = await one.DialAsync();
        await SayAsync(stuck, "2");
        await one.UntilSaidAsync("12");
        sending = Task.Run(async () =>
        {
            for (var i = 0; i < 20; i++) await one.Far.SendAsync(Tcp, part);
        });
        await UntilAsync(() => one.Lasts == 1);
        await sending.WaitAsync(RunningCommand.Soon);
        await SayAsync(await one.DialAsync(), "3");
        await one.UntilSaidAsync("123");
    }

    [Fact]
    public async Task Stopping_interrupts_a_blocked_write_to_a_forwarded_connection()
    {
        await using var one = await Forwarded.StartAsync(toTakeIn: 10);
        var stuck = await one.DialAsync();
        stuck.Socket.ReceiveBufferSize = 4096;
        await SayAsync(stuck, "ready");
        await one.UntilSaidAsync("ready");
        var part = new string('x', 500_000);
        var sending = Task.Run(async () =>
        {
            try
            {
                for (var i = 0; i < 40; i++) await one.Far.SendAsync(Tcp, part);
            }
            catch (Exception error) when (Uterm.TunnelClient.Client.IsEnd(error))
            {
                // Stopping closes the tunnel while the far end is still sending.
            }
        });
        await Task.Delay(500);
        Assert.False(sending.IsCompleted);
        await one.StopAsync();
        await one.Running.WaitAsync(TimeSpan.FromSeconds(2));
        await sending.WaitAsync(RunningCommand.Soon);
    }

    [Fact]
    public async Task They_end_with_the_tunnel_and_those_that_wait_too()
    {
        await using var one = await Forwarded.StartAsync();
        Near[] clients = [await one.DialAsync(), await one.DialAsync()];
        await SayAsync(clients[0], "1");
        await one.UntilSaidAsync("1");
        one.Far.Cut();
        await one.Running.WaitAsync(RunningCommand.Soon);
        foreach (var client in clients) Assert.Equal("", await RestAsync(client));
    }
}
