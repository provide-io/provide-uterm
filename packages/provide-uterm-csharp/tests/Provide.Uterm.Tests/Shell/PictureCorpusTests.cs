//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Render;

namespace Provide.Uterm.Tests.Shell;

public sealed class PictureCorpusTests
{
    internal static JsonElement Read(string file)
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir != null && !Directory.Exists(Path.Combine(dir.FullName, "provide-uterm-ts"))) dir = dir.Parent;
        var path = Path.Combine(dir!.FullName, "provide-uterm-ts", "testdata", file);
        using var data = JsonDocument.Parse(File.ReadAllBytes(path));
        return data.RootElement.Clone();
    }

    private static Pixel Color(JsonElement entry) =>
        new(entry[0].GetByte(), entry[1].GetByte(), entry[2].GetByte(),
            entry.GetArrayLength() == 4 ? entry[3].GetByte() : (byte)255);

    [Fact]
    public void Terminal_colors_and_half_blocks_match_the_reference()
    {
        var corpus = Read("imagerender_golden.json");
        Assert.Equal(5, corpus.GetProperty("sgr").GetArrayLength());
        Assert.Equal(11, corpus.GetProperty("frames").GetArrayLength());
        foreach (var row in corpus.GetProperty("sgr").EnumerateArray())
        {
            foreach (var mode in new[] { "16", "256", "truecolor" })
                Assert.Equal(row.GetProperty(mode).GetString(),
                    TerminalImage.Style(Color(row.GetProperty("fg")), Color(row.GetProperty("bg")), mode));
        }
        foreach (var row in corpus.GetProperty("frames").EnumerateArray())
        {
            var pixels = row.GetProperty("rows").EnumerateArray().SelectMany(r => r.EnumerateArray()).Select(Color).ToArray();
            foreach (var mode in new[] { "16", "256", "truecolor" })
                if (row.TryGetProperty(mode, out var expected))
                    Assert.Equal(expected.GetString(), TerminalImage.Draw(pixels,
                        row.GetProperty("width").GetInt32(), row.GetProperty("height").GetInt32(), mode));
        }
    }

    [Fact]
    public void Every_png_and_gif_frame_matches_including_animation_and_scaling()
    {
        var rows = Read("pictures_golden.json").GetProperty("rows");
        Assert.Equal(95, rows.GetArrayLength());
        var failures = new List<string>();
        foreach (var row in rows.EnumerateArray())
        {
            string name = row.GetProperty("name").GetString()!;
            try
            {
                var decoded = PictureReader.Decode(row.GetProperty("data").GetBytesFromBase64(),
                    row.GetProperty("cols").GetInt32(), row.GetProperty("rows").GetInt32(), "truecolor");
                var want = row.GetProperty("frames").EnumerateArray().Select(frame => frame.GetString());
                if (!want.SequenceEqual(decoded.Frames) || decoded.Fps != row.GetProperty("fps").GetDouble())
                    failures.Add(name);
            }
            catch (InvalidDataException ex) { failures.Add($"{name}: {ex.Message}"); }
        }
        Assert.True(failures.Count == 0, string.Join("\n", failures));
    }

    private static IEnumerable<int> Channels(string frame)
    {
        foreach (var token in frame.Split('\x1b', StringSplitOptions.RemoveEmptyEntries))
        {
            if (!token.StartsWith("[38;2;", StringComparison.Ordinal)) continue;
            var parts = token.Split('m');
            var colors = parts[0][1..].Split(';').Select(int.Parse).ToArray();
            foreach (var cell in parts[1])
            {
                Assert.Equal('▄', cell);
                foreach (var i in new[] { 2, 3, 4, 7, 8, 9 }) yield return colors[i];
            }
        }
    }

    [Fact]
    public void Photographs_match_the_reference()
    {
        var corpus = Read("photos_golden.json");
        Assert.Equal(64, corpus.GetProperty("rows").GetArrayLength());
        var errors = new List<string>();
        foreach (var row in corpus.GetProperty("rows").EnumerateArray())
        {
            string name = row.GetProperty("name").GetString()!;
            var want = row.GetProperty("drawn");
            try
            {
                var actual = PictureReader.Decode(row.GetProperty("data").GetBytesFromBase64(),
                    corpus.GetProperty("width").GetInt32(), corpus.GetProperty("height").GetInt32() / 2, "truecolor");
                if (want.ValueKind == JsonValueKind.Null || want.GetArrayLength() != actual.Frames.Count ||
                    row.GetProperty("fps").GetDouble() != actual.Fps)
                {
                    errors.Add($"{name} timing/count {actual.Fps}/{actual.Frames.Count}");
                    continue;
                }
                foreach (var (frame, expected) in actual.Frames.Zip(want.EnumerateArray()))
                {
                    if (frame == expected.GetString()) continue;
                    var got = Channels(frame).ToArray();
                    var goal = Channels(expected.GetString()!).ToArray();
                    Assert.Equal(goal.Length, got.Length);
                    int delta = got.Zip(goal, (a,b) => Math.Abs(a-b)).Max();
                    // Skia rounds each blend of overlapping WebP frames to eight bits.
                    if (!name.StartsWith("moving", StringComparison.Ordinal) || delta > 2)
                        errors.Add($"{name} delta {delta}");
                }
            }
            catch (InvalidDataException ex)
            {
                if (want.ValueKind != JsonValueKind.Null) errors.Add($"{name}: {ex.Message}");
            }
        }
        Assert.True(errors.Count == 0, string.Join("\n", errors));
    }

    [Theory]
    [InlineData("bitmaps_golden.json", "BMP", 153)]
    [InlineData("tiffs_golden.json", "TIFF", 310)]
    public void Other_containers_are_identified(string file, string format, int count)
    {
        var rows = Read(file).GetProperty("rows");
        Assert.Equal(count, rows.GetArrayLength());
        foreach (var row in rows.EnumerateArray())
        {
            var bytes = row.GetProperty("data").GetBytesFromBase64();
            var error = Assert.Throws<InvalidDataException>(() => PictureReader.Decode(bytes, 7, 3, "16"));
            if (row.GetProperty("drawn").ValueKind != JsonValueKind.Null)
                Assert.Contains(format, error.Message);
        }
    }

    [Fact]
    public void Reject_bad_dimensions_frame_counts_and_short_images()
    {
        foreach (int bad in new[] { int.MinValue, -1, 0, 65536, int.MaxValue })
        {
            Assert.Throws<InvalidDataException>(() => PictureReader.Decode([], bad, 1, "16"));
            Assert.Throws<InvalidDataException>(() => PictureReader.Decode([], 1, bad, "16"));
            Assert.Throws<InvalidDataException>(() => PictureReader.CheckSize(1, 1, bad));
        }
        Assert.Throws<InvalidDataException>(() => PictureReader.CheckSize(4097, 4096, 1));
        Assert.Throws<InvalidDataException>(() => PictureReader.CheckSize(4096, 4096, 17));
        Assert.Throws<InvalidDataException>(() => PictureReader.CheckSize(1, 1, 2001));
        Assert.Throws<InvalidDataException>(() => PictureReader.Decode(new byte[(16 << 20) + 1], 1, 1, "16"));
        foreach (var row in Read("pictures_golden.json").GetProperty("rows").EnumerateArray())
        {
            var data = row.GetProperty("data").GetBytesFromBase64();
            Assert.Throws<InvalidDataException>(() => PictureReader.Decode(data[..(data.Length / 2)], 8, 4, "256"));
        }
    }

    [Theory]
    [InlineData("aaAA", true)]
    [InlineData("AaAA", false)]
    public void Only_ancillary_png_chunks_may_be_ignored(string tag, bool accepted)
    {
        var row = Read("pictures_golden.json").GetProperty("rows").EnumerateArray()
            .First(r => r.GetProperty("data").GetBytesFromBase64()[0] == 137);
        var bytes = row.GetProperty("data").GetBytesFromBase64();
        byte[] chunk = new byte[12];
        System.Text.Encoding.ASCII.GetBytes(tag).CopyTo(chunk, 4);
        System.Buffers.Binary.BinaryPrimitives.WriteUInt32BigEndian(chunk.AsSpan(8),
            Provide.Uterm.Gui.Png.Crc32(chunk.AsSpan(4, 4)));
        byte[] modified = [.. bytes[..33], .. chunk, .. bytes[33..]];
        if (accepted)
            Assert.Equal(PictureReader.Decode(bytes, 4, 2, "16").Frames, PictureReader.Decode(modified, 4, 2, "16").Frames);
        else
            Assert.Throws<InvalidDataException>(() => PictureReader.Decode(modified, 4, 2, "16"));
    }

    [Fact]
    public void Validate_the_requested_mode_before_decoding()
    {
        Assert.Throws<ArgumentException>(() => PictureReader.Decode([], 1, 1, "unknown"));
        Assert.Throws<ArgumentException>(() => TerminalImage.Draw([], 1, 1, "16"));
        Assert.Throws<ArgumentException>(() => TerminalImage.Style(default, default, "bad"));
    }

    [Fact]
    public void Invalid_blocks_fail_as_image_errors()
    {
        var random = new Random(2026);
        foreach (var row in Read("pictures_golden.json").GetProperty("rows").EnumerateArray())
        {
            byte[] source = row.GetProperty("data").GetBytesFromBase64();
            for (int i = 0; i < 16; i++)
            {
                var data = (byte[])source.Clone();
                int pos = random.Next(13, data.Length);
                data[pos] ^= (byte)(1 << random.Next(8));
                try
                {
                    var result = PictureReader.Decode(data, 2, 2, "16");
                    Assert.NotEmpty(result.Frames);
                }
                catch (InvalidDataException ex) { Assert.NotEmpty(ex.Message); }
            }
        }
    }
}
