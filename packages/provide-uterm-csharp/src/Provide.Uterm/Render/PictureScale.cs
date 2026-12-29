//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

namespace Provide.Uterm.Render;

/// <summary>Lanczos scaling with the same quantization and pass order as the reference.</summary>
internal static class PictureScale
{
    private const int Unit = 1 << 22;

    private static double Sinc(double x) => x == 0 ? 1 : Math.Sin(x * Math.PI) / (x * Math.PI);

    // Alpha-weight colors before scaling so invisible colors do not bleed into adjacent pixels.
    private static void Recolor(Pixel[] data, bool restore)
    {
        for (int i = 0; i < data.Length; i++)
        {
            var p = data[i];
            byte Channel(byte value) => restore
                ? p.A == 0 ? value : (byte)Math.Min(255, 255 * value / p.A)
                : (byte)((value * p.A + 127) / 255);
            data[i] = new Pixel(Channel(p.R), Channel(p.G), Channel(p.B), p.A);
        }
    }

    private static byte Clamp(long value) => (byte)Math.Clamp(value >> 22, 0, 255);

    private static Pixel Mix(Pixel[] data, int start, int stride, ReadOnlySpan<int> weights)
    {
        long r = Unit / 2, g = Unit / 2, b = Unit / 2, a = Unit / 2;
        foreach (long w in weights)
        {
            var p = data[start];
            r += p.R * w;
            g += p.G * w;
            b += p.B * w;
            a += p.A * w;
            start += stride;
        }
        return new Pixel(Clamp(r), Clamp(g), Clamp(b), Clamp(a));
    }

    private static Pixel[] Pass(Pixel[] data, int from, int to, int lines, bool across)
    {
        if (from == to) return data;
        if ((long)to * lines > 1 << 26) throw new InvalidDataException("image is too large");
        var output = new Pixel[to * lines];
        double scale = (double)from / to;
        double stretch = Math.Max(1, scale);
        double reach = 3 * stretch;
        int stride = across ? 1 : lines;
        for (int i = 0; i < to; i++)
        {
            double center = (i + 0.5) * scale;
            int first = Math.Max(0, (int)(center - reach + 0.5));
            int count = Math.Min(from, (int)(center + reach + 0.5)) - first;
            var parts = new double[count];
            double total = 0;
            for (int j = 0; j < count; j++)
            {
                double x = (j + first - center + 0.5) / stretch;
                parts[j] = Sinc(x) * Sinc(x / 3);
                total += parts[j];
            }
            var weights = new int[count];
            for (int j = 0; j < count; j++)
                weights[j] = (int)Math.Round(parts[j] / total * Unit, MidpointRounding.AwayFromZero);
            for (int line = 0; line < lines; line++)
            {
                int start = across ? line * from + first : first * lines + line;
                int dest = across ? line * to + i : i * lines + line;
                output[dest] = Mix(data, start, stride, weights);
            }
        }
        return output;
    }

    internal static Pixel[] Resize(Pixel[] data, int w, int h, int width, int height)
    {
        if (w == width && h == height) return data;
        Recolor(data, false);
        data = h - height > Math.Max(0, 2 * (w - width))
            ? Pass(Pass(data, h, height, w, false), w, width, height, true)
            : Pass(Pass(data, w, width, h, true), h, height, width, false);
        Recolor(data, true);
        return data;
    }
}
