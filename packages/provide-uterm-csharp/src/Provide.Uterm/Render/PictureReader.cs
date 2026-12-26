//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using SkiaSharp;

namespace Provide.Uterm.Render;

/// <summary>Bound work before decoding and bound the ANSI output retained for animation.</summary>
public sealed class PictureReader
{
    private readonly List<string> frames = [];
    private readonly int columns;
    private readonly int rows;
    private readonly string mode;
    private int written;

    private PictureReader(int columns, int rows, string mode)
    {
        if (columns is < 1 or > 1000 || rows is < 1 or > 500)
            throw new InvalidDataException($"size {columns}x{rows} is outside 1x1 to 1000x500");
        if (mode is not ("truecolor" or "256" or "16"))
            throw new ArgumentException("unknown color mode", nameof(mode));
        this.columns = columns;
        this.rows = rows;
        this.mode = mode;
    }

    internal static void CheckSize(int width, int height, int count)
    {
        if (width is < 1 or > 65535 || height is < 1 or > 65535 || count is < 1 or > 2000 ||
            (long)width * height > 1 << 24 || (long)width * height * count > 1 << 28)
            throw new InvalidDataException("image is too large");
    }

    internal void Show(Pixel[] data, int width, int height)
    {
        CheckSize(width, height, frames.Count + 1);
        CheckSize(columns, rows * 2, frames.Count + 1);
        // Each cell needs at least a block, even in a solid image.
        if (written + columns * rows > 64 << 20) throw new InvalidDataException("image is too large");
        var resized = width == columns && height == 2 * rows ? data :
            PictureScale.Resize((Pixel[])data.Clone(), width, height, columns, 2 * rows);
        string frame = TerminalImage.Draw(resized, columns, 2 * rows, mode);
        written += frame.Length;
        if (written > 64 << 20) throw new InvalidDataException("image is too large");
        frames.Add(frame);
    }

    public static (IReadOnlyList<string> Frames, double Fps) Decode(byte[] data, int columns, int rows, string mode)
    {
        ArgumentNullException.ThrowIfNull(data);
        if (data.Length > 16 << 20) throw new InvalidDataException("image is too large");
        var output = new PictureReader(columns, rows, mode);
        ReadOnlySpan<byte> file = data;
        if (file.StartsWith(new byte[] { 137, 80, 78, 71, 13, 10, 26, 10 }))
            return (output.frames, new PngReader().Read(file, output));
        if (file.StartsWith("GIF87a"u8) || file.StartsWith("GIF89a"u8))
            return (output.frames, new GifReader(file).Read(output));
        if (file.StartsWith(new byte[] { 255, 216 }) ||
            file.Length >= 12 && file.StartsWith("RIFF"u8) && file[8..12].SequenceEqual("WEBP"u8))
            return (output.frames, output.Photograph(data));
        if (file.StartsWith("BM"u8)) throw new InvalidDataException("unsupported BMP image");
        if (file.StartsWith("II"u8) || file.StartsWith("MM"u8)) throw new InvalidDataException("unsupported TIFF image");
        throw new InvalidDataException("unknown image format");
    }

    private double Photograph(byte[] data)
    {
        if (data.AsSpan().StartsWith("RIFF"u8) &&
            System.Buffers.Binary.BinaryPrimitives.ReadUInt32LittleEndian(data.AsSpan(4)) > data.Length - 8)
            throw new InvalidDataException("incomplete WebP image");
        using var stream = new MemoryStream(data, writable: false);
        using var codec = SKCodec.Create(stream) ?? throw new InvalidDataException("invalid photograph");
        int width = codec.Info.Width, height = codec.Info.Height;
        int count = Math.Max(1, codec.FrameCount);
        CheckSize(width, height, count);
        var info = new SKImageInfo(width, height, SKColorType.Rgba8888, SKAlphaType.Unpremul);
        using var bitmap = new SKBitmap(info);
        var pixels = new Pixel[width * height];
        for (int i = 0; i < count; i++)
        {
            if (codec.GetPixels(info, bitmap.GetPixels(), new SKCodecOptions(i)) != SKCodecResult.Success)
                throw new InvalidDataException("incomplete photograph");
            System.Runtime.InteropServices.MemoryMarshal.Cast<byte, Pixel>(bitmap.GetPixelSpan()).CopyTo(pixels);
            Show(pixels, width, height);
        }
        return codec.FrameInfo is [{ Duration: > 0 } first, ..] ? 1000d / first.Duration : 0;
    }
}
