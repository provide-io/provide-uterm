//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Buffers.Binary;

namespace Provide.Uterm.Render;

/// <summary>GIF sub-blocks, bounded LZW dictionary and compositing on the logical screen.</summary>
internal ref struct GifReader(ReadOnlySpan<byte> source)
{
    private ReadOnlySpan<byte> remaining = source;

    private static InvalidDataException Invalid() => new("invalid GIF image");

    private ReadOnlySpan<byte> Take(int n)
    {
        if (n > remaining.Length) throw Invalid();
        var block = remaining[..n];
        remaining = remaining[n..];
        return block;
    }

    private byte Byte() => Take(1)[0];
    private int Word() => BinaryPrimitives.ReadUInt16LittleEndian(Take(2));

    private Pixel[] Table(byte flags)
    {
        if ((flags & 128) == 0) return [];
        var colors = new Pixel[2 << (flags & 7)];
        for (int i = 0; i < colors.Length; i++) colors[i] = new Pixel(Byte(), Byte(), Byte());
        return colors;
    }

    private void Blocks(Stream target)
    {
        while (true)
        {
            int size = Byte();
            if (size == 0) return;
            target.Write(Take(size));
        }
    }

    private byte[] Unpack(int size)
    {
        int bits = Byte();
        if (bits is < 2 or > 8) throw Invalid();
        using var codes = new MemoryStream();
        Blocks(codes);
        var data = codes.GetBuffer().AsSpan(0, (int)codes.Length);
        int clear = 1 << bits, end = clear + 1;
        int width = bits + 1, next = end + 1, previous = -1;
        int buffer = 0, available = 0, read = 0, written = 0;
        Span<ushort> prefix = stackalloc ushort[4096];
        Span<byte> suffix = stackalloc byte[4096];
        Span<byte> stack = stackalloc byte[4097];
        var pixels = new byte[size];
        byte first = 0;
        while (true)
        {
            while (available < width)
            {
                if (read == data.Length) throw Invalid();
                buffer |= data[read++] << available;
                available += 8;
            }
            int code = buffer & ((1 << width) - 1);
            buffer >>= width;
            available -= width;
            if (code == clear)
            {
                width = bits + 1;
                next = end + 1;
                previous = -1;
                continue;
            }
            if (code == end) return written == size ? pixels : throw Invalid();
            if (code > next || (previous < 0 && code >= clear)) throw Invalid();
            int cursor = code, count = 0;
            if (code == next)
            {
                stack[count++] = first;
                cursor = previous;
            }
            while (cursor >= clear)
            {
                if (cursor <= end || cursor >= next || count >= 4096) throw Invalid();
                stack[count++] = suffix[cursor];
                cursor = prefix[cursor];
            }
            first = (byte)cursor;
            stack[count++] = first;
            if (count > size - written) throw Invalid();
            while (count > 0) pixels[written++] = stack[--count];
            if (previous >= 0 && next < 4096)
            {
                prefix[next] = (ushort)previous;
                suffix[next++] = first;
                if (next == (1 << width) && width < 12) width++;
            }
            previous = code;
        }
    }

    public double Read(PictureReader output)
    {
        Take(6);
        int width = Word(), height = Word();
        PictureReader.CheckSize(width, height, 1);
        byte flags = Byte(), background = Byte();
        Byte();
        var global = Table(flags);
        Pixel[]? canvas = null;
        int count = 0, disposal = 0, transparent = -1, delay = 0;
        bool clear = false;
        while (true)
        {
            byte marker = Byte();
            if (marker == 0x3b && count != 0) return delay > 0 ? 100.0 / delay : 0;
            if (marker == 0x21)
            {
                if (Byte() != 0xf9) { Blocks(Stream.Null); continue; }
                if (Byte() != 4) throw Invalid();
                byte control = Byte();
                int action = (control >> 2) & 7;
                if (action != 0) disposal = action;
                int time = Word();
                if (count == 0) delay = time;
                int index = Byte();
                transparent = (control & 1) == 0 ? -1 : index;
                if (Byte() != 0) throw Invalid();
                continue;
            }
            if (marker != 0x2c) throw Invalid();
            PictureReader.CheckSize(width, height, ++count);
            int x = Word(), y = Word(), w = Word(), h = Word();
            if (w == 0 || h == 0) throw Invalid();
            if (x + w > width || y + h > height) throw new InvalidDataException("image is too large");
            byte local = Byte();
            var colors = (local & 128) != 0 ? Table(local) : global;
            if (colors.Length == 0) throw Invalid();
            var pixels = Unpack(w * h);
            canvas ??= new Pixel[width * height];
            if (count == 1)
            {
                clear = transparent >= 0;
                if (!clear) Array.Fill(canvas, colors[0]);
            }
            var old = disposal >= 3 && (count > 1 || clear) ? (Pixel[])canvas.Clone() : null;
            int at = 0;
            void Pass(int start, int step)
            {
                for (int row = start; row < h; row += step)
                {
                    int dest = (y + row) * width + x;
                    for (int i = 0; i < w; i++)
                    {
                        int ci = pixels[at++];
                        if (ci == transparent) continue;
                        if (ci >= colors.Length) throw Invalid();
                        canvas[dest + i] = colors[ci];
                    }
                }
            }
            if ((local & 64) == 0) Pass(0, 1);
            else { Pass(0, 8); Pass(4, 8); Pass(2, 4); Pass(1, 2); }
            output.Show(canvas, width, height);
            if (old != null) canvas = old;
            if (disposal == 2)
            {
                int index = transparent >= 0 ? transparent : background;
                var fill = transparent >= 0 && clear ? default : colors[index < colors.Length ? index : 0];
                for (int row = y; row < y + h; row++) Array.Fill(canvas, fill, row * width + x, w);
            }
            transparent = -1;
        }
    }
}
