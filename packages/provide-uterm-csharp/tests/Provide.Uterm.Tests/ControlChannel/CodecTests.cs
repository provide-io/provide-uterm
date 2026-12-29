//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Xunit;

namespace Provide.Uterm.Tests.ControlChannel;

public class CodecTests
{
    private static string MustEncode(Dictionary<string, object?> payload) =>
        ControlChannelCodec.EncodeControlFrame(payload);

    private static List<Chunk> FeedAll(global::Provide.Uterm.ControlChannel.Decoder d, params string[] chunks)
    {
        var outList = new List<Chunk>();
        foreach (var c in chunks)
        {
            outList.AddRange(d.Feed(c));
        }

        return outList;
    }

    [Fact]
    public void EncodeTerminalData_EscapesDle()
    {
        Assert.Equal("a\u0010\u0010b", ControlChannelCodec.EncodeTerminalData("a\u0010b"));
        Assert.Equal("plain", ControlChannelCodec.EncodeTerminalData("plain"));
    }

    // A stream that stops right after a DLE cannot say whether it was an escaped DLE or a frame start, so
    // Finish must reject it. The garbage property test reaches this only when its random input happens to
    // end in a lone DLE, which left the line's coverage to chance.
    [Fact]
    public void Finish_RejectsTrailingLoneDle()
    {
        var decoder = new global::Provide.Uterm.ControlChannel.Decoder();
        var data = Assert.IsType<DataChunk>(Assert.Single(decoder.Feed("ab\u0010")));
        Assert.Equal("ab", data.Data);

        var error = Assert.Throws<ProtocolException>(() => decoder.Finish());

        Assert.Equal("truncated control frame", error.Message);
    }

    [Fact]
    public void EncodeControlFrame_Shape()
    {
        var frame = MustEncode(new Dictionary<string, object?> { ["type"] = "ping" });
        var payload = "{\"type\":\"ping\"}";
        var want = "\u0010\u0002" + payload.Length.ToString("x8") + ":" + payload;
        Assert.Equal(want, frame);
        Assert.True(ControlChannelCodec.IsControlFrame(frame));
    }

    [Fact]
    public void EncodeControlFrame_UnicodeByteLength()
    {
        var frame = MustEncode(new Dictionary<string, object?> { ["msg"] = "héllo" });
        Assert.True(ControlChannelCodec.IsControlFrame(frame));
        var d = new global::Provide.Uterm.ControlChannel.Decoder();
        var events = FeedAll(d, frame);
        Assert.Single(events);
        var ctrl = Assert.IsType<ControlChunk>(events[0]);
        Assert.Equal("héllo", ctrl.Control["msg"]);
    }

    [Fact]
    public void EncodeControlFrame_NoHtmlEscaping()
    {
        var frame = MustEncode(new Dictionary<string, object?> { ["cmd"] = "<a&b>" });
        Assert.Contains("<a&b>", frame, StringComparison.Ordinal);
    }

    [Fact]
    public void RoundTrip_MixedDataAndControl()
    {
        var frame = MustEncode(new Dictionary<string, object?> { ["type"] = "hello", ["n"] = 1L });
        var stream = ControlChannelCodec.EncodeTerminalData("before\u0010dle") + frame + "after";
        var d = new global::Provide.Uterm.ControlChannel.Decoder();
        var events = FeedAll(d, stream);
        Assert.Equal(3, events.Count);
        Assert.Equal("before\u0010dle", Assert.IsType<DataChunk>(events[0]).Data);
        var ctrl = Assert.IsType<ControlChunk>(events[1]);
        Assert.Equal("hello", ctrl.Control["type"]);
        Assert.Equal(1L, Convert.ToInt64(ctrl.Control["n"]));
        Assert.Equal("after", Assert.IsType<DataChunk>(events[2]).Data);
    }

    [Fact]
    public void WsBytes_RoundTrip()
    {
        var raw = new byte[] { 0x00, 0x41, 0xFF, 0x80 };
        var s = WsBytes.WsBytesToChannelStr(raw);
        var back = WsBytes.ChannelStrToBytes(s);
        Assert.Equal(raw, back);
    }

    [Fact]
    public void IncrementalFeed_SplitsFrames()
    {
        var frame = MustEncode(new Dictionary<string, object?> { ["type"] = "ping" });
        var d = new global::Provide.Uterm.ControlChannel.Decoder();
        // Feed one byte at a time
        var partial = new List<Chunk>();
        foreach (var ch in frame)
        {
            partial.AddRange(d.Feed(ch.ToString()));
        }

        Assert.Single(partial);
        Assert.Equal("ping", Assert.IsType<ControlChunk>(partial[0]).Control["type"]);
    }

    // Replays reject of testdata/control_channel_golden.json, recorded from Python.
    [Fact]
    public void Decoder_refuses_what_the_reference_refuses()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("control_channel_golden.json")));
        var rows = golden.RootElement.GetProperty("reject").EnumerateArray().ToList();
        Assert.Equal(19, rows.Count);
        foreach (var row in rows)
        {
            var name = row.GetProperty("name").GetString();
            var reported = new List<string>();
            var decoder = new ControlFrameDecoder(new DecoderOptions { OnError = reported.Add });
            var error = Record.Exception(() =>
            {
                foreach (var chunk in row.GetProperty("chunks").EnumerateArray())
                {
                    decoder.Feed(chunk.GetString()!);
                }

                if (row.GetProperty("finish").GetBoolean())
                {
                    decoder.Finish();
                }
            });
            var refusal = Assert.IsType<ProtocolException>(error);
            Assert.Equal((name, row.GetProperty("error").GetString()), (name, refusal.Message));
            Assert.Equal(row.GetProperty("on_error").EnumerateArray().Select(e => e.GetString()), reported);
        }
    }
}
