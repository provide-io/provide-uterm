//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Emulator;
using Provide.Uterm.Tests.Coverage100;
using Provide.Uterm.TermSession;
using Provide.Uterm.Transports;

namespace Provide.Uterm.Tests;

public sealed class ConnectSessionGoldenTests
{
    private static JsonElement Corpus => JsonSerializer.Deserialize<JsonElement>(
        File.ReadAllBytes(Path.Combine(AppContext.BaseDirectory, "testdata", "connectsession_golden.json")));

    [Fact]
    public async Task Telnet_sends_the_high_byte_after_negotiation()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var here = (IPEndPoint)listener.LocalEndpoint;
        await using var session = TransportSession.ConnectTelnet(here.Address.ToString(), here.Port);
        await session.ConnectAsync(limit.Token);
        using var peer = await listener.AcceptTcpClientAsync(limit.Token);
        await session.SendAsync("hé\r", limit.Token);
        var sent = Corpus.GetProperty("telnet")[0].GetProperty("sent")[0].GetString()!;
        var bytes = new byte[TelnetTransport.Offer.Length + sent.Length];
        await peer.GetStream().ReadExactlyAsync(bytes, limit.Token);
        Assert.Equal(sent, Encoding.Latin1.GetString(bytes.AsSpan(TelnetTransport.Offer.Length)));
    }

    private sealed class Wire : IConnectionTransport
    {
        public string Host { get; private set; } = "";
        public int Port { get; private set; }
        public ConnectOptions Options { get; private set; } = new();
        public List<string> Sent { get; } = [];
        public int Closes { get; private set; }
        public bool IsConnected() => Closes == 0;
        public Queue<byte[]>? Reads { get; init; }
        public byte[]? Incoming { get; set; }
        public TaskCompletionSource Drained { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public Task ConnectAsync(string host, int port, ConnectOptions? options = null, CancellationToken cancellationToken = default)
        {
            (Host, Port, Options) = (host, port, options!);
            return Task.CompletedTask;
        }

        public Task SendAsync(byte[] data, CancellationToken cancellationToken = default)
        {
            Sent.Add(Encoding.Latin1.GetString(data));
            return Task.CompletedTask;
        }

        public Task DisconnectAsync(CancellationToken cancellationToken = default)
        {
            Closes++;
            return Task.CompletedTask;
        }

        public async Task<byte[]> ReceiveAsync(int maxBytes, TimeSpan timeout, CancellationToken cancellationToken = default)
        {
            if (Reads is not null)
                return Reads.TryDequeue(out var read) ? read : throw new EndOfStreamException();
            if (Incoming is { } first)
            {
                Incoming = null;
                return first;
            }

            Drained.TrySetResult();
            await Task.Delay(Timeout.Infinite, cancellationToken);
            return [];
        }
    }

    private static string Text(JsonElement obj, string key) =>
        obj.TryGetProperty(key, out var value) ? value.GetString()! : "";

    private static Dictionary<string, string> Headers(JsonElement obj) =>
        obj.TryGetProperty("additional_headers", out var value) ? value.Deserialize<Dictionary<string, string>>()! : [];

    private static TimeSpan Seconds(JsonElement obj, string key) => TimeSpan.FromSeconds(obj.GetProperty(key).GetDouble());

    [Fact]
    public async Task Latin1_data_round_trips_around_a_control_frame()
    {
        var frame = ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "ping" });
        var wire = new Wire { Incoming = [0xe9, .. Encoding.ASCII.GetBytes(frame), 0xf1] };
        var options = new TransportSessionOptions { ControlFrames = true, ReceiveEncoding = ReceiveEncoding.Latin1 };
        await using var session = new TransportSession(wire, _ => Task.CompletedTask, options);
        var seen = new List<object?>();
        session.AddControlFrameWatch(payload => seen.Add(payload["type"]));
        await session.ConnectAsync();
        await wire.Drained.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal("ping", Assert.Single(seen));
        Assert.Equal("éñ", session.Emulator().RawTail);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Decoding_survives_read_boundaries_and_disconnect(bool frames)
    {
        var rows = JsonSerializer.Deserialize<JsonElement>(
            File.ReadAllBytes(Path.Combine(AppContext.BaseDirectory, "testdata", "sessionreads_golden.json")));
        Assert.Equal(5, rows.GetArrayLength());
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        foreach (var row in rows.EnumerateArray())
        {
            var wire = new Wire
            {
                Reads = new Queue<byte[]>(row.GetProperty("reads").EnumerateArray()
                    .Select(read => Convert.FromHexString(read.GetString()!))),
            };
            var options = new TransportSessionOptions
            {
                ControlFrames = frames,
                ReceiveEncoding = Text(row, "encoding") switch
                {
                    "utf-8" => ReceiveEncoding.Utf8,
                    "cp437" => ReceiveEncoding.Cp437,
                    _ => throw new InvalidDataException(),
                },
            };
            await using var session = new TransportSession(wire, _ => Task.CompletedTask, options);
            await session.ConnectAsync(limit.Token);
            while (session.IsConnected()) await Task.Delay(1, limit.Token);
            Assert.Equal(Text(row, "text"), session.Emulator().RawTail);
        }
    }

    [Theory]
    [InlineData("telnet")]
    [InlineData("websocket")]
    public async Task Options_and_bytes_reach_the_transport(string kind)
    {
        var rows = Corpus.GetProperty(kind);
        Assert.NotEmpty(rows.EnumerateArray());
        foreach (var row in rows.EnumerateArray())
        {
            var given = row.GetProperty("kwargs");
            var expected = row.GetProperty("connected_with").GetProperty("kwargs");
            var cols = given.TryGetProperty("cols", out var width) ? width.GetInt32() : 80;
            var rowsHigh = given.TryGetProperty("rows", out var height) ? height.GetInt32() : 25;
            var frames = given.TryGetProperty("control_frames", out var control) && control.GetBoolean();
            var wire = new Wire();
            TransportSession session;
            if (kind == "telnet")
            {
                var options = new TelnetOptions
                {
                    Cols = cols,
                    Rows = rowsHigh,
                    ControlFrames = frames,
                    Term = Text(given, "term"),
                    ReceiveEncoding = Text(given, "receive_encoding") == "latin-1" ? ReceiveEncoding.Latin1 : ReceiveEncoding.Cp437,
                    Timeout = given.TryGetProperty("connect_timeout", out _) ? Seconds(given, "connect_timeout") : default,
                };
                var args = row.GetProperty("connected_with").GetProperty("args");
                session = Sessions.NewTelnetSession(args[0].GetString()!, args[1].GetInt32(), options, wire);
            }
            else
            {
                var options = new WsOptions { Origin = Text(given, "origin"), Headers = Headers(given) };
                if (given.TryGetProperty("ping_interval", out _)) options.PingInterval = Seconds(given, "ping_interval");
                if (given.TryGetProperty("ping_timeout", out _)) options.PingTimeout = Seconds(given, "ping_timeout");
                if (given.TryGetProperty("close_timeout", out _)) options.CloseTimeout = Seconds(given, "close_timeout");
                if (Text(given, "text_frame_encoding") == "cp437") options.TextFrameEncoding = ReceiveEncoding.Cp437;
                session = Sessions.NewWsSession(Text(row, "url"), options,
                    new TransportSessionOptions { Cols = cols, Rows = rowsHigh, ControlFrames = frames }, wire);
            }

            var received = new List<object?>();
            session.AddControlFrameWatch(frame => received.Add(frame["type"]));
            var controlText = ControlChannelCodec.EncodeControlFrame(new Dictionary<string, object?> { ["type"] = "ping" });
            wire.Incoming = [0xe9, .. Encoding.ASCII.GetBytes(controlText)];
            await using (session)
            {
                await session.ConnectAsync();
                await wire.Drained.Task.WaitAsync(TimeSpan.FromSeconds(5));
                Assert.Equal(frames ? 1 : 0, received.Count);
                if (frames) Assert.Equal("ping", received[0]);
                var first = Text(given, "receive_encoding") == "latin-1" ? "é" : "Θ";
                Assert.Equal(first + (frames ? "" : controlText), session.Emulator().RawTail);
                Assert.Equal(cols, session.Snapshot().Cols);
                Assert.Equal(rowsHigh, session.Snapshot().Rows);
                await session.SendAsync("hé\r");
            }

            Assert.Equal(row.GetProperty("closes").GetInt32(), wire.Closes);
            Assert.Equal(row.GetProperty("sent").Deserialize<string[]>(), wire.Sent);
            if (kind == "telnet")
            {
                Assert.Equal(Text(row, "host"), wire.Host);
                Assert.Equal(row.GetProperty("port").GetInt32(), wire.Port);
                Assert.Equal(expected.GetProperty("cols").GetInt32(), wire.Options.Cols);
                Assert.Equal(expected.GetProperty("rows").GetInt32(), wire.Options.Rows);
                Assert.Equal(Text(expected, "term"), wire.Options.Term);
                Assert.Equal(Seconds(expected, "timeout"), wire.Options.Timeout);
            }
            else
            {
                var ws = wire.Options.Ws;
                Assert.Equal(Text(expected, "host"), wire.Host);
                Assert.Equal(expected.GetProperty("port").GetInt32(), wire.Port);
                Assert.Equal(Text(expected, "url"), ws.Url);
                Assert.Equal(Text(expected, "origin"), ws.Origin);
                Assert.Equal(Headers(expected), ws.Headers);
                Assert.Equal(Seconds(expected, "ping_interval"), ws.PingInterval);
                Assert.Equal(Seconds(expected, "ping_timeout"), ws.PingTimeout);
                Assert.Equal(Seconds(expected, "close_timeout"), ws.CloseTimeout);
                var codec = Text(row.GetProperty("construction").GetProperty("kwargs"), "text_frame_encoding");
                Assert.Equal(codec == "latin-1" ? ReceiveEncoding.Latin1 : ReceiveEncoding.Cp437, ws.TextFrameEncoding);
            }
        }
    }

    [Theory]
    [InlineData(ReceiveEncoding.Cp437, 0x82)]
    [InlineData(ReceiveEncoding.Latin1, 0xe9)]
    public async Task Only_text_messages_are_transcoded(ReceiveEncoding codec, byte high)
    {
        await using var server = await LoopbackWsServer.StartAsync(async (socket, context) =>
        {
            var ct = context.RequestAborted;
            await socket.SendAsync("é"u8.ToArray(), System.Net.WebSockets.WebSocketMessageType.Text, true, ct);
            await socket.SendAsync("é"u8.ToArray(), System.Net.WebSockets.WebSocketMessageType.Binary, true, ct);
            await socket.ReceiveAsync(new byte[16], ct);
        });
        await using var transport = new WebSocketTransport();
        await transport.ConnectAsync("", 0, new ConnectOptions { Ws = new WsOptions { Url = server.Url, TextFrameEncoding = codec } });
        Assert.Equal(new byte[] { high }, await transport.ReceiveAsync(16, TimeSpan.FromSeconds(5)));
        Assert.Equal("é"u8.ToArray(), await transport.ReceiveAsync(16, TimeSpan.FromSeconds(5)));
    }
}
