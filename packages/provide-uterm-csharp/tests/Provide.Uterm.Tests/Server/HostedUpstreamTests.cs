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

    private static async Task<string> CreateAsync(HttpClient http, string type, object config, string id = "far", bool isStarted = true)
    {
        var body = JsonSerializer.Serialize(new { session_id = id, connector_type = type, connector_config = config, auto_start = isStarted });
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

    /// <summary>
    /// Whoever was there first is told who may type once the session runs. Until then it is
    /// nobody, and what they typed would go nowhere.
    /// </summary>
    [Fact]
    public async Task A_browser_that_was_there_before_the_session_ran_may_type_too()
    {
        using var board = new LoudTelnet();
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "telnet", new { host = "127.0.0.1", port = board.Port }, isStarted: false);
        var browser = await server.BrowserAsync(server.AdminToken, id);
        await UntilShownAsync(browser, "\"input_mode\":\"hijack\"");

        var (code, _) = await SecurityCorpus.SendAsync(http, "POST", $"/api/sessions/{id}/connect", "{}");
        Assert.Equal(200, code);
        await UntilShownAsync(browser, "\"input_mode\":\"open\"");
        await UntilShownAsync(browser, "welcome to the board");
        await browser.SendAsync("hello out there\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "HELLO OUT THERE");
    }

    /// <summary>A file of host keys with these lines, for as long as the test runs.</summary>
    private sealed class HostKeys : IDisposable
    {
        public HostKeys(params string[] lines) => File.WriteAllLines(Name, lines);

        public string Name { get; } = Path.GetTempFileName();

        public void Dispose() => File.Delete(Name);
    }

    [Fact]
    public async Task An_ssh_session_shows_the_other_side_and_types_to_it()
    {
        List<string> tried = [];
        using var host = new LoopbackSshServer
        {
            Greeting = "welcome to the shell\r\n",
            Admits = asks =>
            {
                tried.Add($"{asks.AuthMethod} {asks.Username} {asks.Password}");
                return asks.Password == "open sesame"; // pragma: allowlist secret
            },
        };
        using var keys = new HostKeys(host.Known($"[127.0.0.1]:{host.Port}"));
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "ssh", new { host = "127.0.0.1", port = host.Port, username = "ada", password = "open sesame", known_hosts = keys.Name }); // pragma: allowlist secret
        await UntilAsync(http, id, status => State(status) == "running" && status.GetProperty("connected").GetBoolean());
        Assert.Contains("password ada open sesame", tried);

        var browser = await server.BrowserAsync(server.AdminToken, id);
        await UntilShownAsync(browser, "welcome to the shell");
        await browser.SendAsync("naïve words\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "na├»ve words"); // UTF-8 there, code page 437 here, as in the reference
        await browser.SendAsync("bye\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        var ended = await UntilAsync(http, id, status => State(status) == "stopped");
        Assert.Equal("the session's program or peer ended", ended.GetProperty("last_error").GetString());
    }

    /// <summary>A host that does not show the key it should have is not signed in to, and it is tried again.</summary>
    [Theory]
    [InlineData("@revoked {0}", "is revoked")]
    [InlineData("nobody", "no key is known for 127.0.0.1 port")]
    public async Task An_ssh_session_goes_to_no_host_that_is_not_known(string line, string why)
    {
        var tried = 0;
        using var host = new LoopbackSshServer { Admits = _ => ++tried > 0 };
        var names = $"[127.0.0.1]:{host.Port}";
        using var keys = new HostKeys(host.Known(line == "nobody" ? "elsewhere" : names), line == "nobody" ? "# nobody" : string.Format(line, host.Known("*")));
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "ssh", new { host = "127.0.0.1", port = host.Port, known_hosts = keys.Name });
        var failed = await UntilAsync(http, id, status => status.GetProperty("last_error").ValueKind == JsonValueKind.String);
        Assert.StartsWith("host key verification failed: ", failed.GetProperty("last_error").GetString());
        Assert.Contains(why, failed.GetProperty("last_error").GetString());
        Assert.Contains(State(failed), new[] { "error", "starting" });
        Assert.Equal(0, tried);
    }

    /// <summary>A file of host keys that cannot be read will not get better by trying again.</summary>
    [Fact]
    public async Task An_ssh_session_with_a_broken_file_of_host_keys_is_stopped()
    {
        using var keys = new HostKeys("box");
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "ssh", new { host = "127.0.0.1", port = 1, known_hosts = keys.Name });
        var ended = await UntilAsync(http, id, status => State(status) == "stopped");
        Assert.Equal($"{keys.Name}: line 1: not a host key", ended.GetProperty("last_error").GetString());
    }

    [Fact]
    public async Task A_websocket_session_shows_the_other_side_and_types_to_it()
    {
        await using var far = await LoopbackWsServer.StartAsync(async (socket, _) =>
        {
            Task Say(string text, WebSocketMessageType type = WebSocketMessageType.Text) => socket.SendAsync(Encoding.Latin1.GetBytes(text), type, true, default);
            await Say("\u00c9\u00cd\u00bb welcome to the feed\r\n", WebSocketMessageType.Binary);
            var heard = new byte[1024];
            while (await socket.ReceiveAsync(heard, default) is { MessageType: WebSocketMessageType.Text } typed)
            {
                var text = Encoding.UTF8.GetString(heard, 0, typed.Count);
                await Say(text.ToUpperInvariant());
                if (text.Contains("bye")) break;
            }

            await socket.CloseAsync(WebSocketCloseStatus.NormalClosure, null, default);
        });
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "websocket", new { url = far.Url + "?token=x" });
        await UntilAsync(http, id, status => State(status) == "running" && status.GetProperty("connected").GetBoolean());

        var browser = await server.BrowserAsync(server.AdminToken, id);
        await UntilShownAsync(browser, "╔═╗ welcome to the feed");
        await browser.SendAsync("hello out there\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "HELLO OUT THERE");
        await browser.SendAsync("bye\r"u8.ToArray(), WebSocketMessageType.Text, true, default);
        await UntilShownAsync(browser, "WebSocket connection closed.");
        var ended = await UntilAsync(http, id, status => State(status) == "stopped");
        Assert.Equal("the session's program or peer ended", ended.GetProperty("last_error").GetString());
    }

    /// <summary>One that will not have the session is not asked again; one that is only not ready is.</summary>
    [Theory]
    [InlineData(403, "server rejected WebSocket connection: HTTP 403", "stopped")]
    [InlineData(503, "server rejected WebSocket connection: HTTP 503", "error")]
    [InlineData(302, "WebSocket upgrade redirect refused: HTTP 302", "error")]
    public async Task A_websocket_session_says_why_the_other_side_refused_it(int status, string why, string state)
    {
        using var far = new HttpListener();
        var port = FreePort();
        far.Prefixes.Add($"http://127.0.0.1:{port}/");
        far.Start();
        var asked = 0;
        _ = Task.Run(async () =>
        {
            while (true)
            {
                var call = await far.GetContextAsync();
                asked++;
                call.Response.StatusCode = status;
                call.Response.Headers["Location"] = "ws://elsewhere.example/";
                call.Response.Close();
            }
        });
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var id = await CreateAsync(http, "websocket", new { url = $"ws://127.0.0.1:{port}/feed" });
        var failed = await UntilAsync(http, id, now => State(now) == state && now.GetProperty("last_error").ValueKind == JsonValueKind.String);
        Assert.Equal($"Failed to connect to ws://127.0.0.1:{port}/feed: {why}", failed.GetProperty("last_error").GetString());
        if (state == "error") await UntilAsync(http, id, _ => asked > 1);
        else Assert.Equal(1, asked);
    }

    private static int FreePort()
    {
        using var probe = new TcpListener(IPAddress.Loopback, 0);
        probe.Start();
        return ((IPEndPoint)probe.LocalEndpoint).Port;
    }

    /// <summary>Where no session may go is said when it is made or changed, and nothing is made.</summary>
    [Theory]
    [InlineData("telnet", """{"host": "10.0.0.7"}""", "connector target '10.0.0.7' resolves to a blocked internal address")]
    [InlineData("ssh", """{"host": "169.254.169.254"}""", "connector target '169.254.169.254' resolves to a blocked metadata address")]
    [InlineData("ssh", """{"client_key_path": "/k"}""", "ssh connector_config.client_key_path is not supported")]
    [InlineData("websocket", """{"url": "ws://user:word@[::1]:9/a?b"}""", "connector target '::1' resolves to a blocked internal address")] // pragma: allowlist secret
    [InlineData("websocket", "{}", "websocket connector requires connector_config.url")]
    [InlineData("websocket", """{"url": null}""", "websocket connector requires connector_config.url")]
    [InlineData("websocket", """{"url": "ws://[::1/"}""", "websocket connector_config.url is not a valid URL")]
    [InlineData("websocket", """{"url": "ws://[10.0.0.7]/"}""", "websocket connector_config.url is not a valid URL")]
    [InlineData("websocket", """{"url": "http://outside.example"}""", "websocket connector_config.url scheme must be ws or wss")]
    [InlineData("websocket", """{"url": 7}""", "websocket connector_config.url scheme must be ws or wss")]
    [InlineData("websocket", """{"url": "ws:///path"}""", "websocket connector_config.url must include a host")]
    public async Task A_session_that_may_not_go_there_is_not_made(string type, string config, string why)
    {
        await using var server = await C100Server.StartAsync(new() { Configure = settings => settings.Security.BlockPrivateConnectorTargets = true });
        using var http = server.Http(server.AdminToken);
        Assert.Equal((422, why), await AskedAsync("POST", "/api/sessions", $$"""{"session_id": "far", "connector_type": "{{type}}", "connector_config": {{config}}}"""));
        Assert.Equal(404, (await SecurityCorpus.SendAsync(http, "GET", "/api/sessions/far")).Status);

        // What was made for an address that is allowed is changed to this one just as little.
        var allowed = type == "websocket" ? """{"url": "WSS://8.8.8.8/"}""" : """{"host": "8.8.8.8"}""";
        var (made, _) = await SecurityCorpus.SendAsync(http, "POST", "/api/sessions", $$"""{"session_id": "far", "connector_type": "{{type}}", "connector_config": {{allowed}}}""");
        Assert.Equal(200, made);
        Assert.Equal((422, why), await AskedAsync("PATCH", "/api/sessions/far", $$"""{"connector_config": {{config}}, "display_name": "Other"}"""));
        Assert.Equal("far", (await SecurityCorpus.SendAsync(http, "GET", "/api/sessions/far")).Body.GetProperty("display_name").GetString());
        Assert.Equal(200, (await SecurityCorpus.SendAsync(http, "PATCH", "/api/sessions/far", """{"display_name": "Other"}""")).Status);

        async Task<(int, string?)> AskedAsync(string method, string path, string body)
        {
            var (code, answer) = await SecurityCorpus.SendAsync(http, method, path, body);
            return (code, SecurityCorpus.Detail(answer));
        }
    }

    [Fact]
    public async Task A_quick_connection_goes_nowhere_that_a_session_may_not()
    {
        await using var server = await C100Server.StartAsync();
        using var http = server.Http(server.AdminToken);
        var (code, answer) = await SecurityCorpus.SendAsync(http, "POST", "/api/connect", """{"connector_type": "telnet", "host": "169.254.169.254"}""");
        Assert.Equal((422, "connector target '169.254.169.254' resolves to a blocked metadata address"), (code, SecurityCorpus.Detail(answer)));
    }
}
