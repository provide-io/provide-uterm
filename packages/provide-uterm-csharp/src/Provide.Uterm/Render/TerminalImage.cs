//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;

namespace Provide.Uterm.Render;

/// <summary>Eight-bit unassociated RGBA, in scanline order.</summary>
public readonly record struct Pixel(byte R, byte G, byte B, byte A = 255);

public static class TerminalImage
{
    private static readonly Pixel[] Colors = Palette();

    private static Pixel[] Palette()
    {
        var colors = new List<Pixel>(256) {
            new(0,0,0), new(170,0,0), new(0,170,0), new(170,85,0),
            new(0,0,170), new(170,0,170), new(0,170,170), new(170,170,170),
            new(85,85,85), new(255,85,85), new(85,255,85), new(255,255,85),
            new(85,85,255), new(255,85,255), new(85,255,255), new(255,255,255)
        };
        ReadOnlySpan<byte> levels = [0, 95, 135, 175, 215, 255];
        foreach (var r in levels)
            foreach (var g in levels)
                foreach (var b in levels)
                    colors.Add(new Pixel(r, g, b));
        for (byte level = 8; level < 248; level += 10) colors.Add(new Pixel(level, level, level));
        return colors.ToArray();
    }

    private static int Nearest(Pixel color, int count)
    {
        int best = 0, distance = int.MaxValue;
        for (int i = 0; i < count; i++)
        {
            var c = Colors[i];
            int r = color.R - c.R, g = color.G - c.G, b = color.B - c.B;
            int d = r * r + g * g + b * b;
            if (d >= distance) continue;
            best = i;
            distance = d;
            if (d == 0) break;
        }
        return best;
    }

    private static int Ansi(Pixel color)
    {
        int i = Nearest(color, 16);
        return i < 8 ? i + 30 : i + 82;
    }

    public static string Style(Pixel fg, Pixel bg, string mode) => mode switch
    {
        "truecolor" => $"\x1b[38;2;{fg.R};{fg.G};{fg.B};48;2;{bg.R};{bg.G};{bg.B}m",
        "256" => $"\x1b[38;5;{Nearest(fg,256)};48;5;{Nearest(bg,256)}m",
        "16" => $"\x1b[{Ansi(fg)};{Ansi(bg)+10}m",
        _ => throw new ArgumentException("unknown color mode", nameof(mode)),
    };

    private static Pixel Visible(Pixel p) => p.A < 128 ? default : p;

    /// <summary>Two pixels per cell, using a lower half block.</summary>
    public static string Draw(ReadOnlySpan<Pixel> pixels, int width, int height, string mode)
    {
        if (pixels.IsEmpty && width == 0 && height == 0) return "\x1b[H";
        if (width is < 1 or > 1000 || height is < 1 or > 1000 || width * height != pixels.Length)
            throw new ArgumentException("invalid frame dimensions");
        var output = new StringBuilder("\x1b[H");
        for (int y = 0; y < height; y += 2)
        {
            string? previous = null;
            for (int x = 0; x < width; x++)
            {
                int i = y * width + x;
                var bottom = i + width < pixels.Length ? pixels[i + width] : default;
                string style = Style(Visible(bottom), Visible(pixels[i]), mode);
                if (style != previous) output.Append(style);
                previous = style;
                output.Append('▄');
            }
            output.Append("\x1b[0m\r\n");
        }
        return output.ToString();
    }
}
