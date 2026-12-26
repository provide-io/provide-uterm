//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net.WebSockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TunnelClient;
using Agent = Provide.Uterm.TunnelClient.Client;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// What a viewer types at a tunnel, between a real server and a real agent: each side was
/// only ever tested against a double that agreed with it.
/// </summary>
public sealed class TypingThroughATunnelTests
{
    private static readonly string[] Typed =
        ["ls -la\r", "x", "\u00e9\u2603", "\u0002\u0000GET / HTTP/1.1\r\n", "\u0001\u0001", "\u0010\u0002\u0010"];

    /// <summary>A server, and an agent's end of the tunnel to a session that anybody may type at.</summary>
    private sealed class Tunnelled(C100Server server, Agent agent) : IAsyncDisposable
    {
        public C100Server Server => server;

        public Agent Agent => agent;

        public static async Task<Tunnelled> StartAsync()
        {
            var server = await C100Server.StartAsync(new()
            {
                Configure = config => (config.Sessions[^1].AutoStart, config.Sessions[^1].InputMode) = (false, "open"),
            });
            var agent = new Agent(
                $"ws{server.BaseUrl[4..]}/tunnel/{C100Server.Session}", server.Config.Auth.WorkerBearerToken ?? "");
            await agent.ConnectAsync();
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (server.Hub.Registry.Get(C100Server.Session)?.IsTunnelWorker != true) await Task.Delay(5, limit.Token);
            return new Tunnelled(server, agent);
        }

        public async Task TypeAsync(ClientWebSocket browser)
        {
            foreach (var text in Typed)
            {
                var message = Encoding.UTF8.GetBytes(ControlChannelCodec.EncodeTerminalData(text));
                await browser.SendAsync(message, WebSocketMessageType.Text, true, CancellationToken.None);
            }
        }

        public async ValueTask DisposeAsync()
        {
            await agent.DisposeAsync();
            await server.DisposeAsync();
        }
    }

    /// <summary>Every message is a frame, and nobody can type one for another channel.</summary>
    [Fact]
    public async Task What_is_typed_goes_to_the_agent_on_the_terminals_own_channel()
    {
        await using var tunnel = await Tunnelled.StartAsync();
        var browser = await tunnel.Server.BrowserAsync(tunnel.Server.AdminToken);
        await tunnel.TypeAsync(browser);
        foreach (var text in Typed)
        {
            // The hub asks for the screen and tells of pauses too: that is nothing for an agent.
            var frame = await tunnel.Agent.RecvAsync().WaitAsync(TimeSpan.FromSeconds(20));
            Assert.Equal((1, 0, text), (frame.Channel, frame.Flags, Encoding.UTF8.GetString(frame.Payload)));
        }
    }

    [Fact]
    public async Task A_shared_program_gets_what_was_typed_and_the_viewer_what_it_says()
    {
        if (OperatingSystem.IsWindows()) return;
        var got = Path.Combine(Path.GetTempPath(), $"uterm-{Guid.NewGuid():N}");
        var typed = Encoding.UTF8.GetBytes(string.Concat(Typed));
        try
        {
            await using var tunnel = await Tunnelled.StartAsync();
            await using var share = new PtyShareSession("tee " + got);
            await share.StartAsync(tunnel.Agent);
            var browser = await tunnel.Server.BrowserAsync(tunnel.Server.AdminToken);
            await tunnel.TypeAsync(browser);

            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(20));
            while (!File.Exists(got) || new FileInfo(got).Length < typed.Length) await Task.Delay(5, limit.Token);
            Assert.Equal(typed, await File.ReadAllBytesAsync(got));

            var seen = "";
            var decoder = new ControlFrameDecoder();
            var buffer = new byte[64 * 1024];
            while (Encoding.UTF8.GetByteCount(seen) < typed.Length)
            {
                var message = await browser.ReceiveAsync(buffer, limit.Token);
                foreach (var chunk in decoder.Feed(Encoding.UTF8.GetString(buffer, 0, message.Count)))
                {
                    seen += chunk is DataChunk data ? data.Data
                        : chunk is ControlChunk { Control: var control } && control["type"] is "term" ? control["data"]
                        : "";
                }
            }

            Assert.Equal(string.Concat(Typed), seen);
        }
        finally
        {
            File.Delete(got);
        }
    }

    [Fact]
    public async Task An_agent_types_only_what_is_for_the_terminal_as_in_the_reference()
    {
        foreach (var row in Rows("share_golden.json", "bridges", 12))
        {
            var messages = new Queue<string?>(row.GetProperty("receives").EnumerateArray().Select(one => one.GetString()));
            var typed = new List<string>();
            await PtyShareSession.TypeAsync(
                () => Task.FromResult(Convert.FromHexString(messages.Dequeue() ?? throw new IOException("the socket failed"))),
                data =>
                {
                    typed.Add(Encoding.UTF8.GetString(data.Span));
                    return Task.CompletedTask;
                });

            // Attached, the reference shows it instead: this port shares a program only.
            var expected = row.GetProperty("log").EnumerateArray()
                .Where(entry => entry[0].GetString() is "write" or "write_local").Select(entry => entry[1].GetString());
            Assert.Equal((Text(row, "name"), JsonSerializer.Serialize(expected)), (Text(row, "name"), JsonSerializer.Serialize(typed)));
        }
    }
}
