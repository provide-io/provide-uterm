//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Pty;

namespace Provide.Uterm.Tests.Pty;

public sealed class CaptureVectorTests
{
    [Theory]
    [InlineData("capture_geometry_frame", CaptureConnector.ChannelGeometry, 11)]
    [InlineData("capture_input_frame", CaptureConnector.ChannelInput, 6)]
    public async Task Capture_frames_use_the_shared_wire_format(string group, byte channel, int count)
    {
        var path = Path.Combine(AppContext.BaseDirectory, "testdata", "behavior", "behavior_vectors.json");
        using var document = JsonDocument.Parse(await File.ReadAllBytesAsync(path));
        var rows = document.RootElement.GetProperty(group);
        Assert.Equal(count, rows.GetArrayLength());
        foreach (var row in rows.EnumerateArray())
        {
            using var stream = new MemoryStream(Convert.FromHexString(row.GetProperty("frame").GetString()!));
            List<CaptureFrame> frames = [];
            await CaptureSocket.ReadFramesAsync(stream, frames.Add, default);
            var frame = Assert.Single(frames);
            Assert.Equal(channel, frame.Channel);
            if (channel == CaptureConnector.ChannelInput)
                Assert.Equal(row.GetProperty("path").GetString(), CaptureConnector.ParseInputPath(frame.Data));
            else
            {
                var size = row.GetProperty("size");
                (int, int)? expected = size.ValueKind == JsonValueKind.Null ? null
                    : (size.GetProperty("cols").GetInt32(), size.GetProperty("rows").GetInt32());
                Assert.Equal(expected, CaptureConnector.ParseGeometry(frame.Data));
            }
        }
    }
}
