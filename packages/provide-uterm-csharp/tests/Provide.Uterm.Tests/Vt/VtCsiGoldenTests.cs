//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Vt;
using VtScreen = Provide.Uterm.Vt.Screen;

namespace Provide.Uterm.Tests.VtSuite;

/// <summary>
/// The inside of a CSI sequence, against testdata/vt_csi_golden.json: a copy of
/// the TypeScript corpus gen_vt_csi_golden.py records from the reference screen.
/// </summary>
public sealed class VtCsiGoldenTests
{
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("vt_csi_golden.json"))).RootElement;

    /// <summary>Display, cursor column, cursor row, hidden, underlined cells.</summary>
    private static string State(params string[] chunks)
    {
        var cols = Golden.GetProperty("cols").GetInt32();
        var rows = Golden.GetProperty("rows").GetInt32();
        var screen = new VtScreen(cols, rows);
        var stream = new VtStream(screen);
        foreach (var chunk in chunks)
        {
            stream.Feed(chunk);
        }

        int[][] underlined =
        [
            .. from y in Enumerable.Range(0, rows)
               from x in Enumerable.Range(0, cols)
               where screen.At(y, x).Underscore
               select new[] { y, x },
        ];
        var display = string.Join('|', screen.Display().Select(row => row.TrimEnd(' ')));
        return JsonSerializer.Serialize(
            new object[] { display, screen.Cursor.X, screen.Cursor.Y, screen.Cursor.Hidden, underlined });
    }

    private static List<(string Text, string Want)> Cases(string family) =>
        [.. Golden.GetProperty(family).EnumerateArray().Select(row => (row[0].GetString()!, JsonSerializer.Serialize(row[1])))];

    private static string[] Apart(string text) => [.. text.Select(c => c.ToString())];

    [Fact]
    public void Sequence_bodies_parse_as_the_reference_parses_them()
    {
        var cases = Cases("records");
        Assert.Equal(1520, cases.Count);
        var wrong = cases
            .Select(c => (Body: JsonSerializer.Serialize(c.Text), c.Want, Got: State("ab\ncd", "\u001b[" + c.Text, "XYZ")))
            .Where(c => c.Want != c.Got)
            .ToList();
        Assert.True(wrong.Count == 0, $"{wrong.Count} differ:\n{string.Join('\n', wrong.Take(20))}");
    }

    // CAN and SUB are left out: once drawn they stop the run of text they are in,
    // and a run ends with its feed.
    [Fact]
    public void Sequences_resume_at_any_character_boundary()
    {
        foreach (var (body, want) in Cases("records").Where(c => c.Text.IndexOfAny(['\u0018', '\u001a']) < 0))
        {
            Assert.Equal((body, want), (body, State(["ab\ncd", .. Apart("\u001b[" + body), "XYZ"])));
        }
    }

    [Fact]
    public void Escapes_that_take_one_more_character_consume_it()
    {
        var cases = Cases("escapes");
        Assert.Equal(9, cases.Count);
        foreach (var (text, want) in cases)
        {
            Assert.Equal((text, want), (text, State("ab\ncd", text, "XYZ")));
            Assert.Equal((text, want), (text, State(["ab\ncd", .. Apart(text), "XYZ"])));
        }
    }

    // HPA is ESC [ n ' in the reference, and its ESC [ n ` has no handler.
    [Theory]
    [InlineData("\u001b[5'", 4)]
    [InlineData("\u001b[5`", 2)]
    [InlineData("\u001b[?5'", 2)]
    [InlineData("\u001b[?5G", 2)]
    public void Horizontal_position_absolute_is_a_quote(string sequence, int column)
    {
        var screen = new VtScreen(12, 4);
        new VtStream(screen).Feed("ab" + sequence);
        Assert.Equal(column, screen.Cursor.X);
    }
}
