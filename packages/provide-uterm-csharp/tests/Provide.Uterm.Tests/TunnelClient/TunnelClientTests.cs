//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.TunnelClient;

public class TunnelClientTests
{
    [Fact]
    public void Codec_RoundTrip_AllChannels()
    {
        foreach (var ch in new byte[]
                 {
                     TunnelProtocol.ChannelControl,
                     TunnelProtocol.ChannelData,
                     TunnelProtocol.ChannelTcp,
                     TunnelProtocol.ChannelHttp,
                 })
        {
            var payload = Encoding.UTF8.GetBytes("hello");
            var frame = TunnelCodec.EncodeFrame(ch, payload, TunnelProtocol.FlagData);
            var decoded = TunnelCodec.DecodeFrame(frame);
            Assert.Equal(ch, decoded.Channel);
            Assert.Equal(payload, decoded.Payload);
            Assert.False(decoded.IsEof);
        }
    }

    [Fact]
    public void Codec_EofFlag()
    {
        var frame = TunnelCodec.EncodeFrame(TunnelProtocol.ChannelData, ReadOnlySpan<byte>.Empty, TunnelProtocol.FlagEof);
        var d = TunnelCodec.DecodeFrame(frame);
        Assert.True(d.IsEof);
    }

    [Fact]
    public void EncodeControl_RequiresType()
    {
        Assert.Throws<ArgumentException>(() =>
            TunnelCodec.EncodeControl(new Dictionary<string, object?> { ["x"] = 1 }));
        var bytes = TunnelCodec.EncodeControl(new Dictionary<string, object?> { ["type"] = "hello" });
        var f = TunnelCodec.DecodeFrame(bytes);
        Assert.True(f.IsControl);
        var msg = TunnelCodec.DecodeControl(f.Payload);
        Assert.Equal("hello", msg["type"]);
    }

    [Fact]
    public void DecodeFrame_TooShort_Throws()
    {
        Assert.Throws<ArgumentException>(() => TunnelCodec.DecodeFrame(new byte[] { 0x01 }));
    }
}
