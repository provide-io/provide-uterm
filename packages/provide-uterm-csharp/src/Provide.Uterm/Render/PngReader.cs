//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;
using System.IO.Compression;
using Provide.Uterm.Gui;

namespace Provide.Uterm.Render;

/// <summary>PNG and APNG. Read at most one filtered scanline at a time.</summary>
internal sealed class PngReader
{
    private int depth, color, channels, width, height;
    private bool interlaced;
    private byte[] palette = [], alpha = [];
    private readonly record struct Area(int W, int H, int X, int Y, int Dispose, int Blend);

    private static int U32(ReadOnlySpan<byte> data) => BinaryPrimitives.ReadInt32BigEndian(data);
    private static int U16(ReadOnlySpan<byte> data) => BinaryPrimitives.ReadUInt16BigEndian(data);

    private static void Require(bool valid)
    {
        if (!valid) throw new InvalidDataException("invalid PNG image");
    }

    private void Header(ReadOnlySpan<byte> body)
    {
        Require(body.Length == 13);
        width = U32(body);
        height = U32(body[4..]);
        PictureReader.CheckSize(width, height, 1);
        depth = body[8];
        color = body[9];
        channels = color switch { 0 or 3 => 1, 2 => 3, 4 => 2, 6 => 4, _ => 0 };
        Require(channels != 0 && body[10] == 0 && body[11] == 0 && body[12] <= 1);
        Require(depth == 8 || depth == 16 && color != 3 || depth is 1 or 2 or 4 && channels == 1);
        interlaced = body[12] == 1;
    }

    public double Read(ReadOnlySpan<byte> file, PictureReader output)
    {
        int frames = 0, declared = 0, sequence = 0;
        double delay = 0;
        using var packed = new MemoryStream();
        Area bounds = default;
        Pixel[]? canvas = null;
        var priorDefault = false;
        int at = 8;
        while (file.Length - at >= 12)
        {
            int length = U32(file[at..]);
            Require(length >= 0 && length <= file.Length - at - 12);
            var chunk = file.Slice(at + 4, length + 4);
            Require(Png.Crc32(chunk) == BinaryPrimitives.ReadUInt32BigEndian(file[(at + length + 8)..]));
            var body = chunk[4..];
            var kind = chunk[..4];
            at += length + 12;
            if (width == 0)
            {
                Require(kind.SequenceEqual("IHDR"u8));
                Header(body);
                bounds = new Area(width, height, 0, 0, 0, 0);
            }
            else if (kind.SequenceEqual("PLTE"u8))
            {
                Require(length is > 0 and <= 768 && length % 3 == 0);
                palette = body.ToArray();
            }
            else if (kind.SequenceEqual("tRNS"u8))
            {
                Require(length <= 256);
                alpha = body.ToArray();
            }
            else if (kind.SequenceEqual("acTL"u8))
            {
                Require(length == 8 && declared == 0 && packed.Length == 0);
                declared = U32(body);
                PictureReader.CheckSize(width, height, declared);
            }
            else if (kind.SequenceEqual("fcTL"u8))
            {
                Require(declared > 0 && length == 26 && U32(body) == sequence++);
                if (packed.Length > 0)
                {
                    priorDefault |= sequence == 1;
                    Show(packed, canvas ??= new Pixel[width * height], bounds, output, ++frames);
                    packed.SetLength(0);
                }
                bounds = new Area(U32(body[4..]), U32(body[8..]), U32(body[12..]), U32(body[16..]), body[24], body[25]);
                Require(bounds.W > 0 && bounds.H > 0 && bounds.X >= 0 && bounds.Y >= 0 &&
                    bounds.X <= width - bounds.W && bounds.Y <= height - bounds.H &&
                    bounds.Dispose <= 2 && bounds.Blend <= 1);
                int divisor = U16(body[22..]);
                if (frames == 0) delay = (double)U16(body[20..]) / (divisor == 0 ? 100 : divisor);
            }
            else if (kind.SequenceEqual("IDAT"u8)) packed.Write(body);
            else if (kind.SequenceEqual("fdAT"u8))
            {
                Require(declared > 0 && length >= 4 && U32(body) == sequence++);
                packed.Write(body[4..]);
            }
            else if (kind.SequenceEqual("IEND"u8))
            {
                Require(length == 0 && packed.Length > 0);
                Show(packed, canvas ??= new Pixel[width * height], bounds, output, ++frames);
                Require(declared == 0 || frames == declared + (priorDefault ? 1 : 0));
                return frames > 1 && delay > 0 ? 1 / delay : 0;
            }
            else Require((kind[0] & 32) != 0);
        }
        throw new InvalidDataException("incomplete PNG image");
    }

    private void Show(MemoryStream packed, Pixel[] canvas, Area bounds, PictureReader output, int count)
    {
        PictureReader.CheckSize(width, height, count);
        var old = bounds.Dispose == 2 ? (Pixel[])canvas.Clone() : null;
        packed.Position = 0;
        using var source = new ZLibStream(packed, CompressionMode.Decompress, true);
        if (!interlaced) Pass(source, canvas, bounds, 0, 0, 1, 1);
        else
        {
            Pass(source, canvas, bounds, 0, 0, 8, 8);
            Pass(source, canvas, bounds, 4, 0, 8, 8);
            Pass(source, canvas, bounds, 0, 4, 4, 8);
            Pass(source, canvas, bounds, 2, 0, 4, 4);
            Pass(source, canvas, bounds, 0, 2, 2, 4);
            Pass(source, canvas, bounds, 1, 0, 2, 2);
            Pass(source, canvas, bounds, 0, 1, 1, 2);
        }
        Require(source.ReadByte() == -1);
        output.Show(canvas, width, height);
        if (old != null) old.CopyTo(canvas, 0);
        else if (bounds.Dispose == 1)
            for (int y = 0; y < bounds.H; y++)
                Array.Clear(canvas, (bounds.Y + y) * width + bounds.X, bounds.W);
    }

    private void Pass(Stream source, Pixel[] canvas, Area area, int x0, int y0, int dx, int dy)
    {
        if (x0 >= area.W || y0 >= area.H) return;
        int columns = (area.W - x0 + dx - 1) / dx;
        int stride = (channels * depth + 7) / 8;
        var scan = new byte[(columns * channels * depth + 7) / 8];
        var above = new byte[scan.Length];
        for (int y = y0; y < area.H; y += dy)
        {
            int filter = source.ReadByte();
            Require(filter is >= 0 and <= 4);
            Require(source.ReadAtLeast(scan, scan.Length, throwOnEndOfStream: false) == scan.Length);
            for (int i = 0; i < scan.Length; i++)
            {
                int a = i < stride ? 0 : scan[i - stride];
                int b = above[i];
                int c = i < stride ? 0 : above[i - stride];
                int add = filter switch { 1 => a, 2 => b, 3 => (a + b) / 2, 4 => PredictNeighbor(a, b, c), _ => 0 };
                scan[i] = unchecked((byte)(scan[i] + add));
            }
            for (int i = 0; i < columns; i++)
            {
                var pixel = Sample(scan, i);
                int at = (area.Y + y) * width + area.X + x0 + i * dx;
                canvas[at] = area.Blend == 0 ? pixel : Over(pixel, canvas[at]);
            }
            (scan, above) = (above, scan);
        }
    }

    private static int PredictNeighbor(int a, int b, int c)
    {
        int x = Math.Abs(b - c), y = Math.Abs(a - c), z = Math.Abs(a + b - 2 * c);
        return x <= y && x <= z ? a : y <= z ? b : c;
    }

    private Pixel Sample(ReadOnlySpan<byte> row, int x)
    {
        int max = (1 << depth) - 1;
        Span<int> samples = stackalloc int[4];
        for (int k = 0; k < channels; k++)
        {
            int bit = (x * channels + k) * depth;
            samples[k] = depth == 16 ? U16(row[(bit / 8)..]) : row[bit / 8] >> (8 - depth - bit % 8) & max;
        }
        int first = samples[0];
        if (color == 3)
        {
            int i = first * 3;
            Require(palette.Length > 0);
            if (i + 2 >= palette.Length) return new Pixel(0, 0, 0);
            return new Pixel(palette[i], palette[i + 1], palette[i + 2], first < alpha.Length ? alpha[first] : (byte)255);
        }
        byte opacity = 255;
        if (color == 0 && alpha.Length == 2 && first == U16(alpha)) opacity = 0;
        if (color == 2 && alpha.Length == 6 && first == U16(alpha) && samples[1] == U16(alpha.AsSpan(2))
            && samples[2] == U16(alpha.AsSpan(4))) opacity = 0;
        byte ToByte(int value) => (byte)(depth == 16 ? value >> 8 : value * 255 / max);
        byte r = ToByte(first);
        if (color is 0 or 4) return new Pixel(r, r, r, color == 4 ? ToByte(samples[1]) : opacity);
        return new Pixel(r, ToByte(samples[1]), ToByte(samples[2]), color == 6 ? ToByte(samples[3]) : opacity);
    }

    private static Pixel Over(Pixel s, Pixel t)
    {
        int a = s.A * 255, b = t.A * (255 - s.A), sum = a + b;
        if (sum == 0) return t;
        byte Mix(byte x, byte y) => (byte)((2 * (x * a + y * b) + sum) / (2 * sum));
        return new Pixel(Mix(s.R, t.R), Mix(s.G, t.G), Mix(s.B, t.B), (byte)((2 * sum + 255) / 510));
    }
}
