//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Gateway;
using Provide.Uterm.Tests.Coverage100;

namespace Provide.Uterm.Tests.Gateway;

/// <summary>The redirects a gateway says it follows in its hello.</summary>
public sealed class GatewayRedirectTests
{
    private const string Start = "ws://scripted/start?a=1";

    private static async Task<JsonDocument> PathsAsync()
    {
        var directory = new DirectoryInfo(AppContext.BaseDirectory);
        while (!File.Exists(Path.Combine(directory.FullName, "spec", "gateway_redirects.json")))
            directory = directory.Parent ?? throw new FileNotFoundException("Missing redirect corpus");
        var file = Path.Combine(directory.FullName, "spec", "gateway_redirects.json");
        return JsonDocument.Parse(await File.ReadAllTextAsync(file));
    }

    [Theory]
    [InlineData("rejected", "gateway_redirect_rejected", 1)]
    [InlineData("accepted", "gateway_redirect_cap_exceeded", 6)]
    public async Task Redirect_warnings_omit_the_destination(string group, string expected, int attempts)
    {
        using var corpus = await PathsAsync();
        var path = corpus.RootElement.GetProperty(group).EnumerateArray()
            .Select(value => value.GetString()!).First(value => value.Contains('?'));
        var sockets = Enumerable.Range(0, attempts).Select(_ => new ScriptedWebSocket()).ToArray();
        foreach (var socket in sockets) socket.EnqueueText(Frame("redirect", "path", path));

        using var messages = new StringWriter();
        var previous = Console.Error;
        try
        {
            Console.SetError(messages);
            var urls = await RunAsync(() => GatewayDrive.RunAsync(new ScriptedDuplexStream(), Start, GatewaySessionTests.Once), sockets);
            Assert.Equal(attempts, urls.Count);
        }
        finally
        {
            Console.SetError(previous);
        }

        Assert.Contains(expected, messages.ToString(), StringComparison.Ordinal);
        Assert.DoesNotContain(path, messages.ToString(), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Redirect_paths_match_the_shared_corpus()
    {
        using var corpus = await PathsAsync();
        var paths = corpus.RootElement;
        var limit = paths.GetProperty("max_bytes").GetInt32();
        foreach (var value in paths.GetProperty("accepted").EnumerateArray())
        {
            var path = value.GetString()!;
            Assert.Equal("ws://scripted" + path, GatewayPump.ApplyRedirect(Start, path));
        }

        foreach (var value in paths.GetProperty("rejected").EnumerateArray())
            Assert.Null(GatewayPump.ApplyRedirect(Start, value.GetString()!));

        Assert.NotNull(GatewayPump.ApplyRedirect(Start, "/" + new string('a', limit - 1)));
        Assert.Null(GatewayPump.ApplyRedirect(Start, "/" + new string('é', limit / 2)));
    }

    private static string Frame(string type, string key, string value) =>
        ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = type, [key] = value });

    /// <summary>Runs one session over the scripted sockets, one per connection, and returns where it connected.</summary>
    private static async Task<List<string>> RunAsync(Func<Task> session, params ScriptedWebSocket[] sockets)
    {
        var urls = new List<string>();
        var saved = GatewayDrive.ConnectWebSocketAsync;
        GatewayDrive.ConnectWebSocketAsync = (uri, _) =>
        {
            urls.Add(uri.OriginalString);
            return Task.FromResult<WebSocket>(sockets[urls.Count - 1]);
        };
        try
        {
            await session().WaitAsync(TimeSpan.FromSeconds(10));
            return urls;
        }
        finally
        {
            GatewayDrive.ConnectWebSocketAsync = saved;
        }
    }

    [Fact]
    public async Task A_redirect_moves_the_client_to_another_path_of_the_same_server()
    {
        var first = new ScriptedWebSocket();
        first.EnqueueText(Frame("session_token", "token", "t-1"));
        // What follows the redirect belongs to a session the client has left.
        first.EnqueueText(Frame("redirect", "path", "/ws/room?b=2") + "late");
        var second = new ScriptedWebSocket();
        second.EnqueueText(Frame("resume_ok", "token", "t-1") + "here\n");
        second.EnqueueClose();
        var local = new ScriptedDuplexStream();

        var urls = await RunAsync(() => GatewayDrive.RunAsync(local, Start, GatewaySessionTests.Once), first, second);

        Assert.Equal(new[] { Start, "ws://scripted/ws/room?b=2" }, urls);
        Assert.Equal("\r\n[Session resumed]\r\nhere\r\n", Encoding.Latin1.GetString(local.Written));
        Assert.Equal(1, first.CloseCalls);
        var hello = ControlChannelCodec.EncodeControlFrame(GatewayPump.HelloFrame());
        Assert.Equal(new[] { hello }, first.Sent.Select(m => Encoding.UTF8.GetString(m.Data)));
        Assert.Equal(
            new[] { Frame("resume", "token", "t-1"), hello },
            second.Sent.Select(m => Encoding.UTF8.GetString(m.Data)));
    }

    [Theory]
    [InlineData("")]
    [InlineData("room")]
    [InlineData("//elsewhere/ws")]
    [InlineData("ws://elsewhere/ws")]
    [InlineData("/ws?next=http://elsewhere")]
    public async Task A_redirect_that_could_leave_the_server_ends_the_session(string path)
    {
        Assert.Null(GatewayPump.ApplyRedirect(Start, path));
        var ws = new ScriptedWebSocket();
        ws.EnqueueText(Frame("redirect", "path", path));
        ws.EnqueueClose();
        Assert.Equal(new[] { Start }, await RunAsync(() => GatewayDrive.RunAsync(new ScriptedDuplexStream(), Start, GatewaySessionTests.Once), ws));
    }

    [Fact]
    public async Task Redirects_that_never_end_are_followed_five_times()
    {
        var sockets = Enumerable.Range(0, 7).Select(_ => new ScriptedWebSocket()).ToArray();
        foreach (var ws in sockets)
        {
            ws.EnqueueText(Frame("redirect", "path", "/again"));
        }

        var urls = await RunAsync(() => GatewayDrive.RunAsync(new ScriptedDuplexStream(), Start, GatewaySessionTests.Once), sockets);
        Assert.Equal(6, urls.Count);
    }
}
