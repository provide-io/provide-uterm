//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Net;
using System.Net.Sockets;
using System.Text.Json;
using Provide.Uterm.Transports;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests;

/// <summary>
/// Telnet as the reference speaks it: testdata/{telnet,telnetparse,telnet_transport}_golden.json,
/// over a connection to a peer that is a script.
/// </summary>
public sealed class TelnetTransportTests
{
    private const string Transport = "telnet_transport_golden.json";

    private static readonly TimeSpan Wait = TimeSpan.FromSeconds(10);

    private static byte[] Bytes(JsonElement list) => [.. list.EnumerateArray().Select(one => one.GetByte())];

    /// <summary>What an event is in the corpus.</summary>
    private static string Told(int command, int option, IEnumerable<byte> body) => $"{command} {option} [{string.Join(' ', body)}]";

    private static List<string> Told(IEnumerable<TelnetEvent> events) => [.. events.Select(one => Told(one.Command, one.Option, one.Body))];

    private static List<string> ToldIn(JsonElement events) => [.. events.EnumerateArray().Select(one =>
        Told(one.GetProperty("cmd").GetInt32(), one.GetProperty("opt").GetInt32(), Bytes(one.GetProperty("body"))))];

    /// <summary>The other corpus of the same: a list, with the option as the first byte of the body.</summary>
    private static string ToldInList(JsonElement one)
    {
        if (one[0].GetString() == "negotiate") return Told(one[1].GetInt32(), one[2].GetInt32(), []);
        var body = Bytes(one[2]);
        return Told(250, body.FirstOrDefault(), body.Skip(1));
    }

    [Fact]
    public void Commands_and_text_are_told_apart()
    {
        foreach (var row in Rows("telnetparse_golden.json", "parses", 22))
        {
            var (text, events, consumed) = TelnetParser.Parse(Bytes(row.GetProperty("input")), row.GetProperty("final").GetBoolean());
            Assert.Equal((Text(row, "name"), row.GetProperty("consumed").GetInt32()), (Text(row, "name"), consumed));
            Assert.Equal(Bytes(row.GetProperty("payload")), text);
            Assert.Equal(ToldIn(row.GetProperty("events")), Told(events));
        }

        foreach (var row in Rows("telnet_golden.json", "parses", 20))
        {
            foreach (var (key, isFinal) in new[] { ("streaming", false), ("final", true) })
            {
                var expected = row.GetProperty(key);
                var (text, events, consumed) = TelnetParser.Parse(Bytes(row.GetProperty("bytes")), isFinal);
                Assert.Equal((Text(row, "name"), expected.GetProperty("consumed").GetInt32()), (Text(row, "name"), consumed));
                Assert.Equal(Bytes(expected.GetProperty("payload")), text);
                Assert.Equal(expected.GetProperty("events").EnumerateArray().Select(ToldInList), Told(events));
                Assert.All(events, one => Assert.Equal(one.Command == 250, one.IsSubnegotiation));
            }
        }
    }

    [Fact]
    public void A_byte_that_would_begin_a_command_is_doubled()
    {
        foreach (var row in Rows("telnetparse_golden.json", "escapes", 6)) Assert.Equal(Bytes(row.GetProperty("output")), TelnetParser.Escape(Bytes(row.GetProperty("input"))));
        foreach (var row in Rows("telnet_golden.json", "sends", 6)) Assert.Equal(Bytes(row.GetProperty("escaped")), TelnetParser.Escape(Bytes(row.GetProperty("bytes"))));
    }

    /// <summary>However it is cut up on its way, it says the same.</summary>
    [Fact]
    public void A_stream_reads_the_same_in_pieces()
    {
        var stream = Bytes(Golden("telnetparse_golden.json", "stream"));
        foreach (var piece in Golden("telnetparse_golden.json", "stream_in_pieces").EnumerateObject())
        {
            List<byte> unread = [], text = [];
            List<string> events = [];
            foreach (var chunk in stream.Chunk(int.Parse(piece.Name)))
            {
                unread.AddRange(chunk);
                var (said, asked, consumed) = TelnetParser.Parse(unread.ToArray());
                unread.RemoveRange(0, consumed);
                text.AddRange(said);
                events.AddRange(Told(asked));
            }

            Assert.Equal(Bytes(piece.Value.GetProperty("payload")), text);
            Assert.Equal(ToldIn(piece.Value.GetProperty("events")), events);
            Assert.Equal(Bytes(piece.Value.GetProperty("leftover")), unread);
        }
    }

    /// <summary>A connection, and the peer's end of it once it has read the offer.</summary>
    private sealed class Line : IAsyncDisposable
    {
        private Line(Socket peer) => Peer = peer;

        public TelnetTransport Transport { get; } = new();

        public Socket Peer { get; private set; }

        public byte[] Offered { get; private set; } = [];

        public static async Task<Line> OpenAsync(ConnectOptions? options = null)
        {
            using var listener = new TcpListener(IPAddress.Loopback, 0);
            listener.Start();
            var accepted = listener.AcceptSocketAsync();
            var line = new Line(null!);
            await line.Transport.ConnectAsync("127.0.0.1", ((IPEndPoint)listener.LocalEndpoint).Port, options);
            line.Peer = await accepted;
            line.Offered = await line.HearAsync(TelnetTransport.Offer.Length);
            return line;
        }

        /// <summary>The next bytes that reach the peer.</summary>
        public async Task<byte[]> HearAsync(int count)
        {
            var heard = new byte[count];
            for (var got = 0; got < count;)
            {
                var n = await Peer.ReceiveAsync(heard.AsMemory(got)).AsTask().WaitAsync(Wait);
                Assert.True(n > 0, $"it ended after {got} of {count} bytes");
                got += n;
            }

            return heard;
        }

        /// <summary>What the peer hears until it is told <c>done</c>, and that it is no more.</summary>
        public async Task<byte[]> HeardAsync()
        {
            await Transport.SendAsync("done"u8.ToArray());
            List<byte> heard = [];
            while (!heard.TakeLast(4).SequenceEqual("done"u8.ToArray())) heard.AddRange(await HearAsync(1));
            return [.. heard.SkipLast(4)];
        }

        public async ValueTask DisposeAsync()
        {
            await Transport.DisposeAsync();
            Peer.Dispose();
        }
    }

    /// <summary>What the other side asks for is answered, and once: an answer that is answered would go round for ever.</summary>
    [Fact]
    public async Task What_is_asked_for_is_answered()
    {
        foreach (var row in Rows(Transport, "answers", 15))
        {
            await using var line = await Line.OpenAsync();
            Assert.Equal(Bytes(Golden(Transport, "handshake").GetProperty("opening_offer")), line.Offered);
            for (var i = 0; i < 2; i++)
            {
                await line.Peer.SendAsync((byte[])[.. Bytes(row.GetProperty("incoming")), (byte)'.']);
                Assert.Equal((Text(row, "name"), "."), (Text(row, "name"), System.Text.Encoding.Latin1.GetString(await line.Transport.ReceiveAsync(64, Wait))));
                if (i == 0) Assert.Equal(Bytes(row.GetProperty("reply")), await line.HeardAsync());
            }

            // Of size and type there is news to tell whenever it is asked for.
            var again = await line.HeardAsync();
            Assert.DoesNotContain((byte)251, again.Take(2));
            Assert.Equal(Text(row, "name") is "do naws" or "do ttype" or "a ttype request", again.Length > 0);
        }
    }

    [Fact]
    public async Task Text_comes_and_goes_as_it_does_in_the_reference()
    {
        foreach (var row in Rows(Transport, "receives", 5))
        {
            await using var line = await Line.OpenAsync();
            List<byte> came = [];
            foreach (var chunk in row.GetProperty("chunks").EnumerateArray())
            {
                await line.Peer.SendAsync(Bytes(chunk));
                came.AddRange(await line.Transport.ReceiveAsync(64, TimeSpan.FromMilliseconds(100)));
            }

            Assert.Equal(row.GetProperty("payloads").EnumerateArray().SelectMany(Bytes), came);
        }

        await using var other = await Line.OpenAsync();
        foreach (var row in Rows(Transport, "sends", 7))
        {
            await other.Transport.SendAsync(Bytes(row.GetProperty("input")));
            Assert.Equal(Bytes(row.GetProperty("wire")), await other.HeardAsync());
        }
    }

    [Fact]
    public async Task The_size_is_told_when_it_changes()
    {
        var size = Golden(Transport, "set_size");
        var sequences = Golden(Transport, "sequences");
        await using (var line = await Line.OpenAsync())
        {
            await line.Transport.SetSizeAsync(size.GetProperty("cols").GetInt32(), size.GetProperty("rows").GetInt32());
            Assert.Equal(Bytes(size.GetProperty("wire")), await line.HeardAsync());
            Assert.Equal(Bytes(sequences.GetProperty("naws_after_resize")), await AskedAsync(line, 255, 253, 31));
        }

        await using (var line = await Line.OpenAsync())
        {
            await line.Transport.SetSizeAsync(255, 25);
            Assert.Equal(Bytes(sequences.GetProperty("naws_with_a_command_byte")), await line.HeardAsync());
        }

        await using (var line = await Line.OpenAsync())
        {
            Assert.Equal([255, 254, 31], await AskedAsync(line, 255, 251, 31));
            Assert.Equal(Bytes(sequences.GetProperty("incoming_will_suppresses_our_will")), await AskedAsync(line, 255, 253, 31));
        }

        static async Task<byte[]> AskedAsync(Line line, params byte[] what)
        {
            await line.Peer.SendAsync((byte[])[.. what, (byte)'.']);
            await line.Transport.ReceiveAsync(64, Wait);
            return await line.HeardAsync();
        }
    }

    [Fact]
    public async Task It_fails_as_the_reference_does()
    {
        var failures = Golden(Transport, "failures");
        await using var line = await Line.OpenAsync();
        await line.Peer.SendAsync(Bytes(failures.GetProperty("partial_then_close").GetProperty("first")).Append((byte)255).ToArray());
        line.Peer.Shutdown(SocketShutdown.Send);
        Assert.Equal(Bytes(failures.GetProperty("partial_then_close").GetProperty("first")), await line.Transport.ReceiveAsync(64, Wait));
        Assert.Equal(Bytes(failures.GetProperty("partial_then_close").GetProperty("second")), await line.Transport.ReceiveAsync(64, Wait));
        Assert.Equal(failures.GetProperty("closed_leaves_it_disconnected").GetBoolean(), line.Transport.IsConnected());

        await using var none = new TelnetTransport();
        Same("receive_before_connect", await Record.ExceptionAsync(() => none.ReceiveAsync(1, Wait)));
        Same("send_before_connect", await Record.ExceptionAsync(() => none.SendAsync([1])));
        Same("set_size_before_connect", await Record.ExceptionAsync(() => none.SetSizeAsync(1, 1)));

        await using var ended = await Line.OpenAsync();
        ended.Peer.Shutdown(SocketShutdown.Send);
        Same("closed_with_nothing_buffered", await Record.ExceptionAsync(() => ended.Transport.ReceiveAsync(1, Wait)));

        await using var endless = await Line.OpenAsync();
        Assert.Equal(TelnetTransport.MaxUnread, Golden(Transport, "max_rx_buffer").GetInt32());
        var sent = endless.Peer.SendAsync((byte[])[255, 250, .. new byte[TelnetTransport.MaxUnread]]);
        Same("unbounded_subnegotiation", await Record.ExceptionAsync(() => endless.Transport.ReceiveAsync(4096, Wait)));
        Assert.False(endless.Transport.IsConnected());

        // The first letter is small here, as in every message of the transports.
        void Same(string name, Exception? failed) => Assert.Equal(failures.GetProperty(name).GetString(), failed!.Message, ignoreCase: true);
    }

    [Fact]
    public async Task A_peer_that_says_nothing_for_a_while_is_still_there()
    {
        await using var line = await Line.OpenAsync();
        for (var i = 0; i < 3; i++) Assert.Empty(await line.Transport.ReceiveAsync(64, TimeSpan.FromMilliseconds(20)));
        Assert.True(line.Transport.IsConnected());
        await line.Peer.SendAsync("at last"u8.ToArray());
        Assert.Equal("at last"u8.ToArray(), await line.Transport.ReceiveAsync(64, Wait));
        Assert.Empty(await line.HeardAsync());
    }

    /// <summary>One that asks without end and reads nothing holds up nobody.</summary>
    [Fact]
    public async Task Answers_that_nobody_reads_are_not_waited_for()
    {
        await using var line = await Line.OpenAsync();
        byte[] ask = [255, 250, 24, 1, 255, 240];
        byte[] asks = [.. Enumerable.Repeat(ask, 10_000).SelectMany(one => one), (byte)'.'];
        for (var i = 0; i < 40; i++)
        {
            var sent = line.Peer.SendAsync(asks, SocketFlags.None);
            Assert.Equal(new byte[] { (byte)'.' }, await line.Transport.ReceiveAsync(4096, Wait));
            await sent;
        }

        Assert.True(line.Transport.IsConnected());
    }
}
