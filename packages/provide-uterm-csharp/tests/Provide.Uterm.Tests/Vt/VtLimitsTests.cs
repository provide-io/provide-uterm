//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using Provide.Uterm.Vt;
using VtScreen = Provide.Uterm.Vt.Screen;

namespace Provide.Uterm.Tests.VtSuite;

/// <summary>
/// Terminal output is untrusted, so nothing it sends may grow state without
/// bound. pyte, the reference, has no such caps; these are the Go port's.
/// </summary>
public class VtLimitsTests
{
    private static string Repeat(string text, int count) => string.Concat(Enumerable.Repeat(text, count));

    [Fact]
    public void Saved_cursors_are_capped_and_drop_the_oldest()
    {
        var screen = new VtScreen(80, 24);
        var stream = new VtStream(screen);
        stream.Feed("\u001b[1;1H\u001b7"); // oldest, dropped
        stream.Feed("\u001b[1;2H" + Repeat("\u001b7", Limits.MaxSavepoints - 1)); // kept
        stream.Feed("\u001b[1;3H\u001b7"); // newest
        Assert.Equal(1024, screen.SavepointCount);

        stream.Feed("\u001b8");
        Assert.Equal(2, screen.Cursor.X);
        stream.Feed(Repeat("\u001b8", Limits.MaxSavepoints - 1));
        Assert.Equal(1, screen.Cursor.X); // the oldest kept save, not the first one
        Assert.Equal(0, screen.SavepointCount);
    }

    [Fact]
    public void Osc_text_is_capped()
    {
        var screen = new VtScreen(80, 24);
        var stream = new VtStream(screen);
        stream.Feed("\u001b]2;");
        for (var i = 0; i < 3; i++)
        {
            stream.Feed(new string('a', Limits.MaxOscBytes / 2) + "\u001bx");
        }

        Assert.Equal(65536, stream.OscBytes);

        // The sequence still ends at its terminator, and later text is drawn.
        stream.Feed("\u0007ok");
        Assert.StartsWith("ok", screen.Display()[0], StringComparison.Ordinal);
        Assert.Equal(Limits.MaxOscBytes - 1, screen.Title.Length); // less the leading ";"
    }

    [Fact]
    public void Osc_cap_counts_utf8_bytes()
    {
        var screen = new VtScreen(80, 24);
        var stream = new VtStream(screen);
        stream.Feed("\u001b]2;" + Repeat("\U0001f600", Limits.MaxOscBytes) + "\u0007");
        Assert.Equal((Limits.MaxOscBytes - 1) / 4 * 4, Encoding.UTF8.GetByteCount(screen.Title));

        // The count restarts with the next sequence.
        stream.Feed("\u001b]2;next\u0007");
        Assert.Equal("next", screen.Title);
    }

    [Fact]
    public void Csi_parameters_are_capped()
    {
        var screen = new VtScreen(80, 24);
        var stream = new VtStream(screen);
        stream.Feed("\u001b[" + Repeat("1;", 2 * Limits.MaxCsiParams));
        Assert.Equal(4096, stream.CsiParamCount);

        stream.Feed("1mok");
        var cell = screen.At(0, 0);
        Assert.Equal("o", cell.Data);
        Assert.True(cell.Bold);
    }

    [Fact]
    public void Combining_marks_per_cell_are_capped()
    {
        const string mark = "\u0315"; // two bytes, never composes
        var screen = new VtScreen(3, 2);
        var stream = new VtStream(screen);
        stream.Feed("a" + Repeat(mark, 256));
        Assert.Equal("a" + Repeat(mark, 128), screen.At(0, 0).Data);

        // The same holds for the previous line's last cell, reached from column 0.
        stream.Feed("\u001b[1;3Hz\u001b[2;1H" + Repeat(mark, 256));
        Assert.Equal("z" + Repeat(mark, 128), screen.At(0, 2).Data);
    }

    // Arbitrary output, repeated so that anything that accumulates does.
    [Fact]
    public void Random_output_keeps_every_cap()
    {
        string[] pieces =
        [
            "\u001b", "7", "8", "]", "0;", "2;", "[", "?", "1", ";", "m", "h", "r", "#8", "$", "(", "\u0007", "\u009b", "\u009c",
            "\u009d", "\\", "a", "\u4e2d", "\U0001f600", "\u0301", "\u0315", "\n", "\r", "\t", "1049", "\ud800",
        ];
        var random = new Random(20261224);
        for (var round = 0; round < 60; round++)
        {
            var chunk = string.Concat(Enumerable.Range(0, random.Next(1, 9)).Select(_ => pieces[random.Next(pieces.Length)]));
            var screen = new VtScreen(20, 5);
            var stream = new VtStream(screen);
            for (var i = 0; i < 40; i++)
            {
                stream.Feed(Repeat(chunk, 128));
            }

            Assert.InRange(screen.SavepointCount, 0, Limits.MaxSavepoints);
            Assert.InRange(stream.OscBytes, 0, Limits.MaxOscBytes);
            Assert.InRange(stream.CsiParamCount, 0, Limits.MaxCsiParams);
            for (var y = 0; y < 5; y++)
            {
                for (var x = 0; x < 20; x++)
                {
                    Assert.InRange(Encoding.UTF8.GetByteCount(screen.At(y, x).Data), 0, Limits.MaxCombiningBytes + 8);
                }
            }
        }
    }
}
