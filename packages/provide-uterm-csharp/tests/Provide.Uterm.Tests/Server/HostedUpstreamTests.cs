//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ServerConfig;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// A session of a type that connects to something is connected to it: what the other side
/// says is seen in a browser, and what is typed there reaches the other side.
/// </summary>
public sealed class HostedUpstreamTests
{
    private static readonly TimeSpan Wait = TimeSpan.FromSeconds(15);

    /// <summary>A telnet server of the test's own: it greets, and says back in capitals what it hears.</summary>
    private sealed class LoudTelnet : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private readonly CancellationTokenSource _closed = new();
        private readonly List<TcpClient> _callers = [];

        public LoudTelnet()
        {
            _listener.Start();
            _ = AcceptAsync();
        }

        public int Port => ((IPEndPoint)_listener.LocalEndpoint).Port;

        public int Calls { get { lock (_callers) return _callers.Count; } }

        private async Task AcceptAsync()
        {
            while (!_closed.IsCancellationRequested)
            {
                var caller = await _listener.AcceptTcpClientAsync(_closed.Token);
                lock (_callers) _callers.Add(caller);
                _ = AnswerAsync(caller.GetStream());
            }
        }

        private async Task AnswerAsync(NetworkStream stream)
        {
            await stream.WriteAsync("welcome to the board\r\n"u8.ToArray());
            var heard = new byte[1024];
            int n;
            while ((n = await stream.ReadAsync(heard)) > 0)
            {
                var text = Encoding.Latin1.GetString(heard, 0, n);
                if (text.Contains("bye"))
                {
                    await stream.WriteAsync("so long\r\n"u8.ToArray());
                    stream.Socket.Shutdown(SocketShutdown.Both);
                    return;
                }

                await stream.WriteAsync(Encoding.Latin1.GetBytes(text.ToUpperInvariant()));
            }
        }

        public void Dispose()
        {
            _closed.Cancel();
            _listener.Stop();
            lock (_callers) _callers.ForEach(caller => caller.Dispose());
        }
    }

    /// <summary>What the browser is told until <paramref name="text"/> is on a screen or in the output.</summary>
    private static async Task UntilShownAsync(ClientWebSocket browser, string text)
    {
        var told = new StringBuilder();
        using var limit = new CancellationTokenSource(Wait);
        while (!told.ToString().Contains(text, StringComparison.Ordinal))
        {
            told.Append(await C100Server.NextMessageAsync(browser).WaitAsync(limit.Token));
        }
    }

    private static async Task<JsonElement> UntilAsync(HttpClient http, string id, Func<JsonElement, bool> holds)
    {
        var since = Stopwatch.StartNew();
        while (true)
        {
            var (_, status) = await SecurityCorpus.SendAsync(http, "GET", $"/api/sessions/{id}");
            if (holds(status)) return status;
            Assert.True(since.Elapsed < Wait, $"the session stays at {status}");
            await Task.Delay(20);
        }
    }

    private static string State(JsonElement status) => status.GetProperty("lifecycle_state").GetString()!;

    private static async Task<string> CreateAsync(HttpClient http, string type, object config, string id = "far")
    {
        var body = JsonSerializer.Serialize(new { session_id = id, connector_type = type, connector_config = config, auto_start = true });
        var (code, made) = await SecurityCorpus.SendAsync(http, "POST", "/api/sessions", body);
        Assert.True((int)code == 200, made.ToString());
        return id;
    }

    [Fact]
    public async Task A_telnet_session_shows_the_other_side_and_types_to_it()
    {
        using var board = new LoudTelnet();
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "telnet", new { host = "127.0.0.1", port = board.Port });
        await UntilAsync(http, id, status => State(status) == "running" && status.GetProperty("connected").GetBoolean());

        var browser = await server.BrowserAsync(server.AdminToken, id);
        await UntilShownAsync(browser, "welcome to the board");
        await browser.SendAsync("hello out there\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "HELLO OUT THERE");
        await browser.SendAsync("bye\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "so long");

        var ended = await UntilAsync(http, id, status => State(status) == "stopped");
        Assert.False(ended.GetProperty("connected").GetBoolean());
        Assert.Equal("the session's program or peer ended", ended.GetProperty("last_error").GetString());
        Assert.Equal(JsonValueKind.Number, ended.GetProperty("stopped_at").ValueKind);
        Assert.Equal(1, board.Calls);
    }
}
