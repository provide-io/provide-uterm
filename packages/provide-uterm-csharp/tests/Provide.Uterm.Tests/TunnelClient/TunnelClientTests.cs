//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Tests.Cli;
using Provide.Uterm.TunnelClient;

namespace Provide.Uterm.Tests.TunnelClient;

public class TunnelClientTests
{
    [Fact]
    public async Task Receive_counts_the_whole_message_including_the_header()
    {
        foreach (var row in SecurityCorpus.Rows("tunnelclient_golden.json", "receive_limits", 2))
        {
            await using var desk = await TunnelDesk.OpenAsync();
            await using var client = new Uterm.TunnelClient.Client(desk.Url.Replace("http", "ws", StringComparison.Ordinal) + "/tunnel/t-1", "worker-token");
            await client.ConnectAsync();
            var peer = await desk.Opened;
            var count = row.GetProperty("bytes").GetInt32();
            var receive = client.RecvAsync().WaitAsync(TimeSpan.FromSeconds(10));
            await peer.SendAsync(new byte[count]);
            if (row.GetProperty("accepted").GetBoolean())
                Assert.Equal(count - 2, (await receive).Payload.Length);
            else
            {
                await Assert.ThrowsAsync<IOException>(() => receive);
                Assert.False(client.Connected);
            }
        }
    }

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
