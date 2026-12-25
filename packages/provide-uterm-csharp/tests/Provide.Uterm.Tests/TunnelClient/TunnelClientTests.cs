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

    [Fact]
    public async Task HttpInspectProxy_ForwardsAndRecords()
    {
        using var upstream = new System.Net.HttpListener();
        var upstreamPort = FreePort();
        upstream.Prefixes.Add($"http://127.0.0.1:{upstreamPort}/");
        upstream.Start();
        var upTask = Task.Run(async () =>
        {
            var ctx = await upstream.GetContextAsync();
            var body = Encoding.UTF8.GetBytes("upstream-body");
            ctx.Response.StatusCode = 200;
            ctx.Response.ContentLength64 = body.Length;
            await ctx.Response.OutputStream.WriteAsync(body);
            ctx.Response.Close();
        });

        var proxy = new HttpInspectProxy($"http://127.0.0.1:{upstreamPort}");
        await proxy.StartAsync("127.0.0.1", 0);
        try
        {
            using var http = new HttpClient();
            var resp = await http.GetStringAsync($"http://127.0.0.1:{proxy.Port}/path");
            Assert.Equal("upstream-body", resp);
            Assert.Contains(proxy.Transactions, t => t.Path.Contains("path", StringComparison.Ordinal) && t.Status == 200);
        }
        finally
        {
            await proxy.StopAsync();
            upstream.Stop();
        }
    }

    [Fact]
    public async Task PtyShare_StartsAndStops()
    {
        var cmd = OperatingSystem.IsWindows() ? "cmd /c exit 0" : "true";
        await using var share = new PtyShareSession(cmd);
        await share.StartAsync();
        // Process may exit quickly; Start must not throw.
        await share.DisposeAsync();
    }

    [Fact]
    public async Task PtyShare_AbsoluteAndMultiToken_Launch()
    {
        // Absolute path branch (Unix) / multi-token (Windows cmd).
        if (OperatingSystem.IsWindows())
        {
            await using var s = new PtyShareSession("cmd /c echo hi");
            await s.StartAsync();
            await s.DisposeAsync();
        }
        else
        {
            await using var s = new PtyShareSession("/bin/echo");
            await s.StartAsync();
            await s.DisposeAsync();
            await using var multi = new PtyShareSession("echo hello-share");
            await multi.StartAsync();
            await multi.DisposeAsync();
        }
    }

    /// <summary>What a program says last is passed on though it has ended, and its errors are too.</summary>
    [Fact]
    public async Task PtyShare_passes_on_all_that_a_program_said()
    {
        if (OperatingSystem.IsWindows()) return;
        var script = Path.Combine(Path.GetTempPath(), $"uterm-{Guid.NewGuid():N}");
        await File.WriteAllTextAsync(script, "echo trouble >&2\nhead -c 200000 /dev/zero | tr '\\0' x\necho '<the end>'\n");
        try
        {
            var said = new List<byte>();
            await using (var share = new PtyShareSession($"/bin/sh {script}"))
            {
                await share.StartAsync(async data =>
                {
                    await Task.Delay(5); // A slow tunnel: the program is long gone.
                    said.AddRange(data.ToArray());
                });
                while (share.Running) await Task.Delay(10);
            }

            var text = Encoding.UTF8.GetString(said.ToArray());
            Assert.Contains("trouble\n", text);
            Assert.Equal(200000, text.Count(one => one == 'x'));
            Assert.EndsWith("<the end>\n", text.Replace("trouble\n", "", StringComparison.Ordinal));
        }
        finally
        {
            File.Delete(script);
        }
    }
}
