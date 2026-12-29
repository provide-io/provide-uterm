//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using Microsoft.DevTunnels.Ssh;
using Microsoft.DevTunnels.Ssh.Algorithms;
using Microsoft.DevTunnels.Ssh.Events;
using Microsoft.DevTunnels.Ssh.Messages;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests;

/// <summary>What the SSH client does with a host that says much, asks questions, or cannot be reached.</summary>
public sealed class SshTransportTests
{
    private static readonly TimeSpan Wait = TimeSpan.FromSeconds(15);

    private static ConnectOptions Options(string password = "p") => new()
    {
        Ssh = new SshOptions { User = "ada", Password = password, InsecureSkipHostKeyVerify = true },
    };

    /// <summary>The library keeps whatever comes. A host that says more than is read has to wait.</summary>
    [Fact]
    public async Task A_host_that_says_much_waits_for_its_reader()
    {
        const int Much = 6 * SshTransport.MaxWaitingBytes;
        using var host = new LoopbackSshServer { Greeting = new string('x', Much) };
        await using var held = new Held(new SshTransport());
        await held.Transport.ConnectAsync("127.0.0.1", host.Port, Options());

        var since = Stopwatch.StartNew();
        while (held.Transport.WaitingBytes <= SshTransport.MaxWaitingBytes)
        {
            Assert.True(since.Elapsed < Wait, $"the host said {held.Transport.WaitingBytes}");
            await Task.Delay(10);
        }

        await Task.Delay(300);
        Assert.InRange(held.Transport.WaitingBytes, 1, SshTransport.MaxWaitingBytes + (1 << 17));
        var read = 0;
        while (read < Much) read += (await held.Transport.ReceiveAsync(1 << 16, Wait)).Length;
        Assert.Equal(Much, read);
    }

    [Fact]
    public async Task A_host_that_waits_for_a_reader_is_left_all_the_same()
    {
        using var host = new LoopbackSshServer { Greeting = new string('x', 4 * SshTransport.MaxWaitingBytes) };
        var transport = new SshTransport();
        await transport.ConnectAsync("127.0.0.1", host.Port, Options());
        var since = Stopwatch.StartNew();
        while (transport.WaitingBytes <= SshTransport.MaxWaitingBytes && since.Elapsed < Wait) await Task.Delay(10);
        await transport.DisconnectAsync().WaitAsync(Wait);
        Assert.False(transport.IsConnected());
    }

    private sealed class Held(SshTransport transport) : IAsyncDisposable
    {
        public SshTransport Transport => transport;

        public async ValueTask DisposeAsync() => await transport.DisconnectAsync();
    }

    /// <summary>The password answers the one question for it, and no other question.</summary>
    [Theory]
    [InlineData("Password: ", null, true)]
    [InlineData("ada's password:", null, true)]
    [InlineData("Your birthday? ", null, false)]
    [InlineData("Password: ", "Code: ", false)]
    public async Task A_host_that_asks_for_the_password_is_told_it(string question, string? another, bool isTold)
    {
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        List<string> heard = [];
        var served = ServeAsync();
        var transport = new SshTransport();

        // The host opens no shell, so all of them fail in the end.
        await Assert.ThrowsAnyAsync<Exception>(() => transport.ConnectAsync("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port, Options("open sesame")));
        await served.WaitAsync(Wait);
        Assert.Equal(isTold ? ["open sesame"] : [], heard);

        async Task ServeAsync()
        {
            using var caller = await listener.AcceptTcpClientAsync();
            listener.Stop();
            using var session = new SshServerSession(new SshSessionConfiguration(), new TraceSource("none"))
            {
                Credentials = new SshServerCredentials(SshAlgorithms.PublicKey.ECDsaSha2Nistp256.GenerateKeyPair()),
            };
            var over = new TaskCompletionSource();
            session.Closed += (_, _) => over.TrySetResult();
            session.Authenticating += (_, asked) =>
            {
                if (asked.AuthenticationType != SshAuthenticationType.ClientInteractive) return;
                if (asked.InfoResponse is { } told)
                {
                    heard.AddRange(told.Responses!);
                    return;
                }

                asked.InfoRequest = new AuthenticationInfoRequestMessage("a host");
                asked.InfoRequest.AddPrompt(question, false);
                if (another is not null) asked.InfoRequest.AddPrompt(another, false);
            };
            try
            {
                await session.ConnectAsync(caller.GetStream());
                await over.Task;
            }
            catch (Exception)
            {
                // The caller has gone.
            }
        }
    }

    [Fact]
    public async Task A_host_that_does_not_answer_is_given_up()
    {
        using var silent = new TcpListener(IPAddress.Loopback, 0);
        silent.Start();
        var options = Options();
        options.Timeout = TimeSpan.FromMilliseconds(300);
        var port = ((IPEndPoint)silent.LocalEndpoint).Port;
        var late = await Assert.ThrowsAnyAsync<Exception>(() => new SshTransport().ConnectAsync("127.0.0.1", port, options).WaitAsync(Wait));
        Assert.IsType<TimeoutException>(late);
        Assert.Equal($"SSH connection to 127.0.0.1 port {port} timed out", late.Message);
    }

    /// <summary>Only the addresses that were judged are dialled, one after the other; the name is not looked up.</summary>
    [Fact]
    public async Task It_goes_to_the_addresses_it_is_given()
    {
        using var host = new LoopbackSshServer();
        await using var held = new Held(new SshTransport());
        var options = new ConnectOptions
        {
            Addresses = [IPAddress.IPv6Loopback, IPAddress.Loopback],
            Ssh = Options().Ssh,
        };
        await held.Transport.ConnectAsync("no-such-host.invalid", host.Port, options);
        Assert.Equal((IPAddress.Loopback, true), (held.Transport.Peer, held.Transport.IsConnected()));
    }
}
