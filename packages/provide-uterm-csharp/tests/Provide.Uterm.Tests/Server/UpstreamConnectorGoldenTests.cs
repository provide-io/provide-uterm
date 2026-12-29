//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Provide.Uterm.Connectors;
using Provide.Uterm.Server;
using Provide.Uterm.Transports;
using Renci.SshNet.Security;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Server;

/// <summary>
/// The connectors with another server at the other end, driven through a script as the
/// reference's were for testdata/{telnet,ssh,ws}connector_golden.json.
/// </summary>
public sealed class UpstreamConnectorGoldenTests
{
    private const string Telnet = "telnetconnector_golden.json";
    private const string Ssh = "sshconnector_golden.json";
    private const string Ws = "wsconnector_golden.json";

    /// <summary>The other side, from a list. With nothing left it is silent, or gone when it is to be.</summary>
    private sealed class ScriptedWire(IEnumerable<UpstreamData?> chunks, IPAddress? peer, bool isGone = false) : IUpstreamWire
    {
        private readonly Queue<UpstreamData?> _chunks = new(chunks);

        public List<byte[]> Sent { get; } = [];

        public int Disconnects { get; private set; }

        public IPAddress? Peer => peer;

        public Task ConnectAsync(CancellationToken ct) => Task.CompletedTask;

        public async Task<UpstreamData?> ReceiveAsync(CancellationToken ct)
        {
            if (_chunks.TryDequeue(out var next)) return next;
            if (!isGone) await Task.Delay(Timeout.Infinite, ct);
            return null;
        }

        public Task SendAsync(byte[] data, CancellationToken ct)
        {
            if (isGone) throw new IOException("send failed");
            Sent.Add(data);
            return Task.CompletedTask;
        }

        public Task DisconnectAsync()
        {
            Disconnects++;
            return Task.CompletedTask;
        }
    }

    private static readonly IPAddress Public = IPAddress.Parse("203.0.113.7");

    private static UpstreamConnector Connector(string corpus, JsonElement config, IUpstreamWire wire)
    {
        var settings = config.EnumerateObject().ToDictionary(one => one.Name, one => ValueOf(one.Value));
        return corpus switch
        {
            Ssh => new SshSessionConnector("sess-1", "Demo Session", settings, _ => { }, wire),
            Ws => new WebSocketSessionConnector("sess-1", "Demo Session", settings, _ => { }, wire),
            _ => new TelnetSessionConnector("sess-1", "Demo Session", settings, _ => { }, wire),
        };
    }

    /// <summary>A setting as the server has it from a request.</summary>
    private static object? ValueOf(JsonElement value) => value.ValueKind switch
    {
        JsonValueKind.String => value.GetString(),
        JsonValueKind.True => true,
        JsonValueKind.False => false,
        JsonValueKind.Null => null,
        JsonValueKind.Number => value.TryGetInt64(out var whole) && !value.GetRawText().Contains('.') ? whole : value.GetDouble(),
        JsonValueKind.Array => value.EnumerateArray().Select(ValueOf).ToList(),
        _ => value.EnumerateObject().ToDictionary(one => one.Name, one => ValueOf(one.Value)),
    };

    /// <summary>A connector that has all it needs besides what the row says.</summary>
    private static UpstreamConnector Ready(string corpus, IUpstreamWire wire, JsonElement config = default)
    {
        var whole = config.ValueKind == JsonValueKind.Object ? JsonNode.Parse(config.GetRawText())!.AsObject() : [];
        if (corpus == Ssh) whole["known_hosts"] = "/etc/ssh/known_hosts";
        if (corpus == Ws) whole["url"] = Golden(corpus, "url").GetString();
        return Connector(corpus, JsonSerializer.SerializeToElement(whole), wire);
    }

    /// <summary>
    /// The corpus writes bytes as Latin-1 and marks already decoded SSH text separately.
    /// </summary>
    private static List<UpstreamData?> Chunks(JsonElement written) => [.. written.EnumerateArray()
        .Where(one => one.ValueKind != JsonValueKind.String || one.GetString() != "")
        .Select(one =>
        {
            var text = one.ValueKind == JsonValueKind.Object && !one.GetProperty("binary").GetBoolean();
            var said = one.ValueKind == JsonValueKind.String ? one.GetString()! : Text(one, "data")!;
            return said.Length == 0 ? null : new UpstreamData((text ? Encoding.UTF8 : Encoding.Latin1).GetBytes(said), text);
        })];

    /// <summary>The same of a WebSocket, whose messages say of themselves whether they are text.</summary>
    private static List<UpstreamData?> Messages(JsonElement written) => [.. written.EnumerateArray().Select(one =>
        one.ValueKind == JsonValueKind.String ? new UpstreamData(Encoding.UTF8.GetBytes(one.GetString()!), IsText: true)
        : one.TryGetProperty("closed", out _) ? null
        : one.GetProperty("binary").GetBoolean() ? new UpstreamData(Encoding.Latin1.GetBytes(Text(one, "data")!))
        : new UpstreamData(Encoding.UTF8.GetBytes(Text(one, "data")!), IsText: true))];

    private static List<UpstreamData?> Said(string corpus, JsonElement row, string key) =>
        corpus == Ws ? Messages(row.GetProperty(key == "chunks" ? "frames" : key)) : Chunks(row.GetProperty(key));

    private static string Fingerprint(SshKeyAuth key)
    {
        using var file = SshTransport.PrivateKey(key);
        return "SHA256:" + Convert.ToBase64String(SHA256.HashData(((KeyHostAlgorithm)file.HostKeyAlgorithms.First()).Data)).TrimEnd('=');
    }

    private static JsonNode Stable(object frames)
    {
        var node = JsonSerializer.SerializeToNode(frames)!;
        foreach (var frame in node is JsonArray many ? many.Select(one => one!.AsObject()) : [node.AsObject()]) frame["ts"] = 1700000000.0;
        return node;
    }

    private static void Same(string name, JsonElement expected, object actual) => Assert.True(
        JsonNode.DeepEquals(JsonNode.Parse(expected.GetRawText()), Stable(actual)),
        $"{name}: expected {expected.GetRawText()}, got {Stable(actual).ToJsonString()}");

    /// <summary>What is done in the row of this name; without one the other side is only asked for what it says.</summary>
    private static IReadOnlyList<(string Action, string Argument)> Steps(string name, int chunks) => name switch
    {
        "a session that says nothing" => [],
        "nothing to read" => [("poll", "")],
        "CP437 input" => [("input", "é界🙂")],
        "input sent upstream" => [("input", "")],
        "input the endpoint cannot spell" or "input outside ASCII sent upstream" => [("input", "")],
        "control taken and held" => [("control", "pause")],
        "control taken and released" => [("control", "pause"), ("control", "resume")],
        "a step requested" => [("control", "step")],
        "a control action nobody defined" => [("control", "rewind")],
        "the mode changed to hijack" => [("mode", "hijack")],
        "the mode changed back" => [("mode", "open")],
        "the screen cleared" => [("poll", ""), ("clear", "")],
        _ => Enumerable.Repeat(("poll", ""), chunks).ToList(),
    };

    private static async Task<IReadOnlyList<Dictionary<string, object?>>> PolledAsync(UpstreamConnector connector)
    {
        try
        {
            using var silence = new CancellationTokenSource(TimeSpan.FromMilliseconds(100));
            await connector.WaitForOutputAsync(silence.Token);
        }
        catch (OperationCanceledException)
        {
            // It says nothing.
        }

        return connector.Poll();
    }

    [Theory]
    [InlineData(Telnet, 14)]
    [InlineData(Ssh, 44)]
    [InlineData(Ws, 21)]
    public async Task Settings_are_read_as_the_reference_reads_them(string corpus, int count)
    {
        foreach (var row in Rows(corpus, "config_cases", count))
        {
            var name = Text(row, "name")!;
            if (Text(row, "error") is { } error)
            {
                Assert.Equal((name, error), (name, Assert.Throws<ArgumentException>(() => Connector(corpus, row.GetProperty("config"), new ScriptedWire([], null))).Message));
                continue;
            }

            var connector = Connector(corpus, row.GetProperty("config"), new ScriptedWire([], null));
            Same(name, row.GetProperty("snapshot"), connector.GetSnapshot());
            Assert.Equal((name, Text(row, "analysis")), (name, connector.GetAnalysis()));
            if (connector is SshSessionConnector ssh) Assert.Equal(row.GetProperty("client_keys").EnumerateArray().Select(one => one.GetString()), ssh.Options.Keys.Select(Fingerprint));
            await connector.EndAsync();
        }
    }

    [Theory]
    [InlineData(Telnet, 20, "list\r\n", "naïve\r\n")]
    [InlineData(Ssh, 26, "ls -la\r\n", "echo naïve\r\n")]
    [InlineData(Ws, 23, "list\r\n", "naïve\r\n")]
    public async Task A_session_goes_as_the_references_does(string corpus, int count, string typed, string unusual)
    {
        foreach (var row in Rows(corpus, "drive_cases", count))
        {
            var name = Text(row, "name")!;
            var chunks = Said(corpus, row, "chunks");
            var wire = new ScriptedWire(chunks, Public);
            var connector = Ready(corpus, wire, row.GetProperty("config"));
            await connector.OpenAsync(CancellationToken.None);
            List<Dictionary<string, object?>> said = [];
            foreach (var (action, argument) in Steps(name, chunks.Count))
            {
                said.AddRange(action switch
                {
                    "poll" => await PolledAsync(connector),
                    "input" => await connector.AnswerInputAsync(argument.Length > 0 ? argument : name == "input sent upstream" ? typed : unusual, CancellationToken.None),
                    "control" => connector.HandleControl(argument),
                    "mode" => connector.SetMode(argument),
                    _ => connector.ClearScreen(),
                });
            }

            Same(name, row.GetProperty("messages"), said);
            Same(name, row.GetProperty("snapshot"), connector.GetSnapshot());
            Assert.Equal((name, Text(row, "analysis")), (name, connector.GetAnalysis()));
            Assert.Equal((name, row.GetProperty("connected").GetBoolean()), (name, connector.IsConnected()));
            Assert.Equal(row.GetProperty("sent").EnumerateArray().Select(one => one.GetString()), wire.Sent.Select((corpus == Ws ? Encoding.UTF8 : Encoding.Latin1).GetString));
            await connector.EndAsync();
            Assert.Equal((name, 1, false), (name, wire.Disconnects, connector.IsConnected()));
        }
    }

    /// <summary>What the other side said last is still shown when a write finds it gone.</summary>
    [Theory]
    [InlineData(Telnet)]
    [InlineData(Ssh)]
    [InlineData(Ws)]
    public async Task A_write_that_finds_it_gone_shows_its_last_words(string corpus)
    {
        foreach (var row in Rows(corpus, "failed_writes", 3))
        {
            var name = Text(row, "name")!;
            var connector = Ready(corpus, new ScriptedWire(Said(corpus, row, "left"), Public, isGone: true));
            await connector.OpenAsync(CancellationToken.None);

            Same(name, row.GetProperty("messages"), await connector.AnswerInputAsync("x", CancellationToken.None));
            Assert.Equal((name, Text(row, "analysis"), row.GetProperty("connected").GetBoolean()), (name, connector.GetAnalysis(), connector.IsConnected()));
            Same(name, row.GetProperty("typed_after"), await connector.AnswerInputAsync("y", CancellationToken.None));
            Same(name, row.GetProperty("polled_after"), await PolledAsync(connector));
        }
    }

    /// <summary>One that is neither gone nor says anything is given up after a while.</summary>
    [Fact]
    public async Task Last_words_that_do_not_come_are_not_waited_for()
    {
        var wire = new FailingWire(new ScriptedWire([new UpstreamData("half a word"u8.ToArray())], Public));
        var connector = Ready(Telnet, wire);
        await connector.OpenAsync(CancellationToken.None);

        var said = await connector.AnswerInputAsync("x", CancellationToken.None).WaitAsync(UpstreamConnector.LastOutput * 4);

        Assert.Equal(["term", "snapshot", "snapshot"], said.Select(frame => frame["type"]));
        Assert.False(connector.IsConnected());
        await connector.WaitForOutputAsync(CancellationToken.None);
        Assert.Empty(connector.Poll());
    }

    /// <summary>It says all it has to and reads nothing before: a long paste that is echoed does not stop for ever.</summary>
    [Fact]
    public async Task What_it_says_is_read_while_something_is_typed()
    {
        var wire = new CrowdedWire();
        var connector = Ready(Telnet, wire);
        await connector.OpenAsync(CancellationToken.None);

        var said = await connector.AnswerInputAsync("x", CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(10));

        Assert.Equal("echo", string.Concat(said.Where(frame => (string)frame["type"]! == "term").Select(frame => frame["data"])));
        Assert.Contains("Sent 1 characters upstream.", (string)connector.GetSnapshot()["screen"]!, StringComparison.Ordinal);
    }

    [Theory]
    [InlineData(Telnet)]
    [InlineData(Ssh)]
    [InlineData(Ws)]
    public void It_refuses_a_mode_that_it_does_not_have(string corpus)
    {
        var connector = Ready(corpus, new ScriptedWire([], null));
        Assert.Equal(Text(Golden(corpus, "mode_refusal"), "error"), Assert.Throws<ArgumentException>(() => connector.SetMode("readonly")).Message);
    }

    /// <summary>The address that was reached counts, and not only those that its name had when the session was made.</summary>
    [Theory]
    [InlineData(Telnet, "169.254.169.254", false, true)]
    [InlineData(Ssh, "169.254.169.254", false, true)]
    [InlineData(Ssh, "10.0.0.5", true, true)]
    [InlineData(Ws, "169.254.169.254", false, true)]
    [InlineData(Ws, null, false, false)]
    [InlineData(Ws, "10.0.0.5", false, false)]
    [InlineData(Ws, "10.0.0.5", true, true)]
    [InlineData(Telnet, null, false, false)]
    [InlineData(Telnet, "10.0.0.5", false, false)]
    [InlineData(Telnet, "10.0.0.5", true, true)]
    public async Task A_peer_that_is_off_limits_is_left_at_once(string corpus, string? address, bool blocksPrivate, bool isRefused)
    {
        var wire = new ScriptedWire([], address is null ? null : IPAddress.Parse(address));
        var config = JsonSerializer.SerializeToElement(new Dictionary<string, object> { ["block_private_connector_targets"] = blocksPrivate });
        var connector = Ready(corpus, wire, config);

        var refusal = await Record.ExceptionAsync(() => connector.OpenAsync(CancellationToken.None));

        Assert.Equal(isRefused, refusal is EgressBlockedException);
        Assert.Equal((!isRefused, isRefused ? 1 : 0), (connector.IsConnected(), wire.Disconnects));
    }

    /// <summary>Takes nothing that is typed.</summary>
    private sealed class FailingWire(IUpstreamWire inner) : IUpstreamWire
    {
        public IPAddress? Peer => inner.Peer;

        public Task ConnectAsync(CancellationToken ct) => inner.ConnectAsync(ct);

        public Task<UpstreamData?> ReceiveAsync(CancellationToken ct) => inner.ReceiveAsync(ct);

        public Task SendAsync(byte[] data, CancellationToken ct) => throw new IOException("send failed");

        public Task DisconnectAsync() => inner.DisconnectAsync();
    }

    /// <summary>Takes what is typed once the four letters it has to say are read, and not before.</summary>
    private sealed class CrowdedWire : IUpstreamWire
    {
        private readonly TaskCompletionSource _isRead = new();
        private int _said;

        public IPAddress? Peer => null;

        public Task ConnectAsync(CancellationToken ct) => Task.CompletedTask;

        public async Task<UpstreamData?> ReceiveAsync(CancellationToken ct)
        {
            if (_said < 4) return new([(byte)"echo"[_said++]]);
            _isRead.TrySetResult();
            await Task.Delay(Timeout.Infinite, ct);
            return null;
        }

        public Task SendAsync(byte[] data, CancellationToken ct) => _isRead.Task;

        public Task DisconnectAsync() => Task.CompletedTask;
    }
}
