//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using Provide.Uterm.Bridge;
using Provide.Uterm.Client;
using Provide.Uterm.Conformance;
using Provide.Uterm.Gateway;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests.Client;

/// <summary>What a client carries is for the server that it was given, and not for one that this names.</summary>
public sealed class RedirectTests
{
    private const string Moved = "/moved";

    /// <summary>A server that sends everybody elsewhere on itself, and counts who asks for what.</summary>
    private sealed class Mover : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly List<string> _asked = [];

        public Mover()
        {
            _listener.Start();
            _ = ServeAsync();
        }

        public string Place => $"{_listener.LocalEndpoint}";

        public string[] Asked
        {
            get { lock (_asked) return [.. _asked]; }
        }

        public void Dispose() => _listener.Dispose();

        private async Task ServeAsync()
        {
            while (true)
            {
                using var client = await _listener.AcceptTcpClientAsync();
                using var reader = new StreamReader(client.GetStream(), Encoding.ASCII);
                var first = await reader.ReadLineAsync();
                lock (_asked) _asked.Add(first!.Split(' ')[1]);
                while (await reader.ReadLineAsync() is { Length: > 0 }) { }
                await client.GetStream().WriteAsync(Encoding.ASCII.GetBytes(
                    $"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{Place}{Moved}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
            }
        }
    }

    public static TheoryData<string> Clients => ["hub client", "conformance", "worker link", "transport", "tunnel", "gateway"];

    [Theory]
    [MemberData(nameof(Clients))]
    public async Task No_client_follows_a_redirect(string name)
    {
        using var server = new Mover();
        var (http, socket) = ($"http://{server.Place}", $"ws://{server.Place}/ws");
        Func<Task> call = name switch
        {
            "hub client" => async () =>
            {
                using var client = HijackClient.WithBearer(http, "sesame");
                await client.Health();
            },
            "conformance" => async () =>
            {
                using var client = new HijackClient(http, httpClient: new HttpClient(new LiveStatusRecordingHandler()));
                await client.Health();
            },
            "worker link" => async () =>
            {
                await using var link = new TermBridge();
                await link.ConnectAsync(new Uri(socket));
            },
            "transport" => () => new WebSocketTransport().ConnectAsync("", 0, new ConnectOptions { Ws = new WsOptions { Url = socket } }),
            "tunnel" => () => new Provide.Uterm.TunnelClient.Client(socket, "sesame").ConnectAsync(),
            _ => () => GatewayDrive.ConnectWebSocketAsync(new Uri(socket), CancellationToken.None),
        };

        var refused = await Assert.ThrowsAnyAsync<Exception>(call);
        Assert.Contains("307", refused.ToString(), StringComparison.Ordinal);
        Assert.DoesNotContain(Moved, refused.ToString(), StringComparison.Ordinal);
        Assert.Single(server.Asked);
    }
}
