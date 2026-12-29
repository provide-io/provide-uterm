//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.Net.Sockets;
using Provide.Uterm.Gui;
using Provide.Uterm.Vnc;

namespace Provide.Uterm.Tests.Coverage100;

/// <summary>
/// The RFB client against <see cref="FakeRfbServer"/>: each handshake refusal,
/// the framebuffer-update loop and every way it ends, and input injection.
/// </summary>
public sealed class Coverage100RfbClientTests
{
    private static async Task<string> RefusalAsync(FakeRfbServer server)
    {
        await using (server)
        {
            await using var client = new RfbClient();
            var ex = await Assert.ThrowsAnyAsync<Exception>(() => client.StartAsync(new TcpClient("127.0.0.1", server.Port)));
            Assert.False(client.IsConnected);
            return ex.Message;
        }
    }

    [Fact]
    public async Task Handshake_refusals_name_what_the_server_got_wrong()
    {
        Assert.Contains("no types", await RefusalAsync(new FakeRfbServer { SecurityTypes = Array.Empty<byte>() }), StringComparison.Ordinal);
        Assert.Contains("does not offer security type None", await RefusalAsync(new FakeRfbServer { SecurityTypes = new byte[] { 2 } }), StringComparison.Ordinal);
        Assert.Contains("security rejected", await RefusalAsync(new FakeRfbServer { SecurityResult = 1 }), StringComparison.Ordinal);
        Assert.Contains("unsupported RFB security type 2", await RefusalAsync(new FakeRfbServer { Version = "RFB 003.003\n", LegacySecurityType = 2 }), StringComparison.Ordinal);
        Assert.Contains("dimensions out of range: 0x2", await RefusalAsync(new FakeRfbServer { Width = 0 }), StringComparison.Ordinal);
        Assert.Contains("desktop name too long", await RefusalAsync(new FakeRfbServer { NameLength = 5000 }), StringComparison.Ordinal);
    }

    [Fact]
    public async Task A_non_rfb_greeting_falls_back_to_3_3()
    {
        await using var server = new FakeRfbServer { Version = "HELLO WORLD\n" };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        Assert.True(client.IsConnected);
        Assert.Equal((4, 2), (client.Width, client.Height));
    }

    [Fact]
    public async Task Updates_paint_the_framebuffer_and_input_reaches_the_server()
    {
        var pixel = new byte[] { 0x11, 0x22, 0x33, 0 };
        var input = new TaskCompletionSource<byte[]>(TaskCreationOptions.RunContinuationsAsynchronously);
        var requested = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var server = new FakeRfbServer
        {
            NameLength = 0,
            AfterInit = async (s, ct) =>
            {
                await s.WriteAsync(FakeRfbServer.FramebufferUpdate(
                    (1, 0, 1, 1, RfbClient.EncodingRaw, pixel),
                    (0, 0, 1, 1, RfbClient.EncodingCopyRect, new byte[4])), ct);
                var req = await FakeRfbServer.ReadAsync(s, 10, ct); // the incremental request that follows
                Assert.Equal(new byte[] { 3, 1 }, req[..2]);
                requested.TrySetResult();
                input.TrySetResult(await FakeRfbServer.ReadAsync(s, 6 + 8, ct));
                await FakeRfbServer.ReadAsync(s, 1, ct); // hold until the client goes
            },
        };

        var client = new RfbClient();
        client.InjectPointer(1, 1, 1); // not connected: dropped
        client.InjectKey(0x61, true);
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await requested.Task.WaitAsync(TimeSpan.FromSeconds(10));
        var shot = client.Screenshot();
        Assert.Equal((4, 2), (shot.Width, shot.Height));
        Assert.NotEqual(new RgbaImage(4, 2).Pixels, shot.Pixels);

        client.InjectPointer(70000, -5, 1);
        client.InjectKey(0x61, false);
        var sent = await input.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.Equal(RfbClient.EncodePointerEvent(65535, 0, 1), sent[..6]);
        Assert.Equal(RfbClient.EncodeKeyEvent(0x61, false), sent[6..]);

        // Disposing while the loop waits for the next message cancels it.
        await client.DisposeAsync();
        Assert.False(client.IsConnected);
        Assert.Equal((1, 1), (client.Screenshot().Width, client.Screenshot().Height));
        client.InjectKey(0x61, true); // disconnected: dropped
    }

    // The pixel format asked for puts blue first and carries no alpha.
    [Fact]
    public async Task A_screenshot_has_the_colours_the_server_sent_and_is_opaque()
    {
        var shot = await ScreenshotAfterAsync((1, 0, 1, 1, RfbClient.EncodingRaw, new byte[] { 0x11, 0x22, 0x33, 0 }));
        Assert.Equal(new byte[] { 0x33, 0x22, 0x11, 255 }, shot.Pixels[4..8]);
    }

    [Fact]
    public async Task A_copied_rectangle_shows_up_where_it_was_copied_to()
    {
        var shot = await ScreenshotAfterAsync(
            (0, 0, 2, 1, RfbClient.EncodingRaw, new byte[] { 1, 0, 0, 0, 2, 0, 0, 0 }),
            (2, 1, 2, 1, RfbClient.EncodingCopyRect, new byte[4]));
        Assert.Equal("1200/0012", Blues(shot));
    }

    private static async Task<RgbaImage> ScreenshotAfterAsync(
        params (ushort X, ushort Y, ushort W, ushort H, int Enc, byte[] Body)[] rects)
    {
        var painted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var server = new FakeRfbServer
        {
            AfterInit = async (s, ct) =>
            {
                await s.WriteAsync(FakeRfbServer.FramebufferUpdate(rects), ct);
                await FakeRfbServer.ReadAsync(s, 10, ct); // asks for more once this update is painted
                painted.TrySetResult();
                await FakeRfbServer.ReadAsync(s, 1, ct); // hold until the client goes
            },
        };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await painted.Task.WaitAsync(TimeSpan.FromSeconds(10));
        return client.Screenshot();
    }

    /// <summary>The blue of each pixel, a row at a time.</summary>
    private static string Blues(RgbaImage image) => string.Join('/', Enumerable.Range(0, image.Height)
        .Select(y => string.Concat(Enumerable.Range(0, image.Width).Select(x => image.Pixels[(((y * image.Width) + x) * 4) + 2]))));

    /// <summary>A 3x3 screen whose blue reads 1 to 9, in reading order.</summary>
    private static readonly byte[] Numbered = FakeRfbServer.FramebufferUpdate(
        (0, 0, 3, 3, RfbClient.EncodingRaw, Enumerable.Range(1, 9).SelectMany(n => new byte[] { (byte)n, 0, 0, 0 }).ToArray()));

    /// <summary>Clears the first pixel; that it was not shows the session had ended.</summary>
    private static readonly byte[] After = FakeRfbServer.FramebufferUpdate((0, 0, 1, 1, RfbClient.EncodingRaw, new byte[4]));

    private static byte[] Copy(ushort srcX, ushort srcY, ushort x, ushort y, ushort w, ushort h)
    {
        var source = new byte[4];
        BinaryPrimitives.WriteUInt16BigEndian(source, srcX);
        BinaryPrimitives.WriteUInt16BigEndian(source.AsSpan(2), srcY);
        return FakeRfbServer.FramebufferUpdate((x, y, w, h, RfbClient.EncodingCopyRect, source));
    }

    /// <summary>The numbered screen once the client has read the messages and stopped.</summary>
    private static async Task<RgbaImage> PlayAsync(params byte[][] messages)
    {
        await using var server = new FakeRfbServer
        {
            Width = 3,
            Height = 3,
            AfterInit = async (s, ct) =>
            {
                await s.WriteAsync(messages.Prepend(Numbered).SelectMany(m => m).ToArray(), ct);
                s.Socket.Shutdown(SocketShutdown.Send);
                await s.CopyToAsync(Stream.Null, ct); // until the client goes: a close with requests unread is a reset
            },
        };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await client.ReadLoop!.WaitAsync(TimeSpan.FromSeconds(10));
        return client.Screenshot();
    }

    [Theory]
    [InlineData(0, 0, 2, 2, 1, 1, "123/456/781")] // apart
    [InlineData(0, 0, 0, 1, 3, 2, "123/123/456")] // down onto itself
    [InlineData(0, 1, 0, 0, 3, 2, "456/789/789")] // up onto itself
    [InlineData(0, 0, 1, 0, 2, 3, "112/445/778")] // right onto itself
    [InlineData(1, 0, 0, 0, 2, 3, "233/566/899")] // left onto itself
    [InlineData(0, 0, 1, 1, 2, 2, "123/412/745")] // down and right
    [InlineData(1, 1, 0, 0, 2, 2, "563/896/789")] // up and left
    [InlineData(1, 0, 0, 1, 2, 2, "123/236/569")] // down and left
    [InlineData(0, 1, 1, 0, 2, 2, "145/478/789")] // up and right
    [InlineData(0, 0, 0, 0, 3, 3, "123/456/789")] // onto itself exactly
    public async Task A_copy_may_overlap_its_source(
        ushort srcX, ushort srcY, ushort x, ushort y, ushort w, ushort h, string expected)
    {
        var shot = await PlayAsync(Copy(srcX, srcY, x, y, w, h));
        Assert.Equal(expected, Blues(shot));
        Assert.All(Enumerable.Range(0, 9), n => Assert.Equal(255, shot.Pixels[(n * 4) + 3]));
    }

    [Theory]
    [InlineData(2, 0, 0, 0, 2, 1)] // source partly outside, to the right
    [InlineData(0, 2, 0, 0, 1, 2)] // source partly outside, below
    [InlineData(3, 0, 0, 0, 1, 1)] // source wholly to the right
    [InlineData(0, 3, 0, 0, 1, 1)] // source wholly below
    [InlineData(65535, 65535, 0, 0, 1, 1)] // source as far as can be
    [InlineData(0, 0, 2, 0, 2, 1)] // destination partly outside, to the right
    [InlineData(0, 0, 0, 2, 1, 2)] // destination partly outside, below
    [InlineData(0, 0, 3, 0, 1, 1)] // destination wholly outside
    [InlineData(0, 0, 65535, 65535, 1, 1)] // destination as far as can be
    [InlineData(0, 0, 0, 0, 65535, 65535)] // destination as large as can be
    public async Task A_copy_that_leaves_the_screen_ends_the_session(
        ushort srcX, ushort srcY, ushort x, ushort y, ushort w, ushort h) =>
        Assert.Equal("123/456/789", Blues(await PlayAsync(Copy(srcX, srcY, x, y, w, h), After)));

    /// <summary>A copy names its source even when it copies nothing, and any source will do for nothing.</summary>
    [Theory]
    [InlineData(0, 0)]
    [InlineData(0, 1)]
    [InlineData(1, 0)]
    public async Task An_empty_copy_is_consumed_exactly(ushort w, ushort h) =>
        Assert.Equal("023/456/789", Blues(await PlayAsync(Copy(9, 9, 0, 0, w, h), After)));

    [Fact]
    public async Task A_copy_cut_short_draws_nothing() =>
        Assert.Equal("123/456/789", Blues(await PlayAsync(Copy(0, 0, 2, 2, 1, 1)[..^1])));

    [Fact]
    public async Task Pixels_sent_for_outside_the_screen_end_the_session() =>
        Assert.Equal("123/456/789", Blues(await PlayAsync(
            FakeRfbServer.FramebufferUpdate((2, 0, 2, 1, RfbClient.EncodingRaw, new byte[8])), After)));

    private static async Task LoopEndsOnAsync(byte[] message)
    {
        await using var server = new FakeRfbServer
        {
            AfterInit = async (s, ct) =>
            {
                await s.WriteAsync(message, ct);
                await FakeRfbServer.ReadAsync(s, 1, ct); // hold until the client goes
            },
        };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await client.ReadLoop!.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.True(client.IsConnected); // the loop ends; the connection stays until disposed
    }

    /// <summary>A colour map of <paramref name="colours"/> entries, each three 16-bit values. A client that asked for true colour has no use for it.</summary>
    private static byte[] ColourMap(ushort colours)
    {
        var message = new byte[6 + (colours * 6)];
        Array.Fill(message, (byte)0xEE);
        message[0] = 1;
        BinaryPrimitives.WriteUInt16BigEndian(message.AsSpan(4), colours);
        return message;
    }

    private static byte[] CutText(int length, byte[] text)
    {
        var message = new byte[8 + text.Length];
        message[0] = 3;
        BinaryPrimitives.WriteInt32BigEndian(message.AsSpan(4), length);
        text.CopyTo(message, 8);
        return message;
    }

    [Fact]
    public async Task Messages_that_paint_nothing_do_not_stop_the_updates_after_them()
    {
        var painted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        await using var server = new FakeRfbServer
        {
            AfterInit = async (s, ct) =>
            {
                await s.WriteAsync(new byte[] { 2 }, ct); // Bell
                await s.WriteAsync(ColourMap(0), ct);
                await s.WriteAsync(ColourMap(ushort.MaxValue), ct);
                await s.WriteAsync(CutText(0, Array.Empty<byte>()), ct);
                await s.WriteAsync(CutText(RfbInputFilter.MaxCutText, new byte[RfbInputFilter.MaxCutText]), ct);
                // A CopyRect names its source even when it copies nothing.
                await s.WriteAsync(FakeRfbServer.FramebufferUpdate(
                    (0, 0, 0, 0, RfbClient.EncodingCopyRect, new byte[] { 9, 9, 9, 9 }),
                    (1, 0, 1, 1, RfbClient.EncodingRaw, new byte[] { 0x11, 0x22, 0x33, 0 })), ct);
                await FakeRfbServer.ReadAsync(s, 10, ct); // one request, for the one update
                painted.TrySetResult();
                await FakeRfbServer.ReadAsync(s, 1, ct); // hold until the client goes
            },
        };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await painted.Task.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.NotEqual(new RgbaImage(4, 2).Pixels, client.Screenshot().Pixels);
        Assert.False(client.ReadLoop!.IsCompleted);
    }

    private static byte[] Rect(ushort w, ushort h, int enc) => FakeRfbServer.FramebufferUpdate((0, 0, w, h, enc, Array.Empty<byte>()));

    [Fact]
    public async Task The_update_loop_stops_on_anything_it_cannot_parse()
    {
        await LoopEndsOnAsync(new byte[] { 4 }); // no message has this number
        await LoopEndsOnAsync(CutText(RfbInputFilter.MaxCutText + 1, Array.Empty<byte>()));
        var tooMany = new byte[4];
        BinaryPrimitives.WriteUInt16BigEndian(tooMany.AsSpan(2), 5000);
        await LoopEndsOnAsync(tooMany);
        await LoopEndsOnAsync(Rect(RfbClient.MaxDimension + 1, 1, RfbClient.EncodingRaw));
        await LoopEndsOnAsync(Rect(1, RfbClient.MaxDimension + 1, RfbClient.EncodingRaw));
        await LoopEndsOnAsync(Rect(1, 1, 7)); // unsupported encoding
    }

    [Fact]
    public async Task The_update_loop_ends_when_the_server_hangs_up()
    {
        await using var server = new FakeRfbServer(); // closes once the init exchange is done
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        await client.ReadLoop!.WaitAsync(TimeSpan.FromSeconds(10));
        Assert.True(client.IsConnected);
    }

    [Fact]
    public async Task Input_to_a_reset_connection_is_dropped()
    {
        await using var server = new FakeRfbServer
        {
            AfterInit = (s, _) =>
            {
                s.Socket.LingerState = new LingerOption(true, 0);
                s.Socket.Close(); // RST, before the server's TcpClient would shut down with a FIN
                return Task.CompletedTask;
            },
        };
        await using var client = new RfbClient();
        await client.StartAsync(new TcpClient("127.0.0.1", server.Port));
        // The loop sees the reset; writes into the dead socket then fail inside.
        await client.ReadLoop!.WaitAsync(TimeSpan.FromSeconds(10));
        client.InjectPointer(1, 1, 0);
        client.InjectKey(0x61, true);
        Assert.True(client.IsConnected);
    }
}
