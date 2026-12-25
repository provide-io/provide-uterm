//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Tests.ScreenSuite;

/// <summary>
/// The default menu scan is linear and must give what the reference's regex
/// gives. The regex itself, backtracking and all, is the oracle here.
/// </summary>
public class ScreenMenuExtractionTests
{
    // The default pattern of provide.uterm.screen.extract_menu_options. $ is the
    // same in both engines: the end, or just before a final newline. Only inputs
    // on which .NET's \s and Python's agree are compared below.
    private static readonly Regex Reference = new(
        @"[<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$)", RegexOptions.CultureInvariant);

    private static string Backtrack(string screen) =>
        Text(Reference.Matches(screen)
            .Select(m => (m.Groups[1].Value, PyText.PyStrip(m.Groups[2].Value)))
            .Where(option => option.Item2.Length > 0));

    private static string Scan(string screen, string pattern = "") =>
        Text(Extract.ExtractMenuOptions(screen, pattern).Select(option => (option.Key, option.Description)));

    private static string Text(IEnumerable<(string Key, string Description)> options) =>
        JsonSerializer.Serialize(options.Select(option => new[] { option.Key, option.Description }));

    // Every tail of up to six symbols from the alphabet that matters.
    [Fact]
    public void Matches_backtracking_on_every_short_tail()
    {
        string[] symbols = [" ", "x", "\n", "<", "[B]"];
        var level = new List<string> { "<A>" };
        for (var depth = 0; depth <= 6; depth++)
        {
            foreach (var text in level)
            {
                Assert.Equal((text, Backtrack(text)), (text, Scan(text)));
            }

            level = level.SelectMany(text => symbols.Select(symbol => text + symbol)).ToList();
        }
    }

    [Fact]
    public void Matches_the_golden_corpus()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("screen_golden.json")));
        foreach (var row in golden.RootElement.GetProperty("menu_options").EnumerateArray())
        {
            var screen = row.GetProperty("screen").GetString()!;
            var pattern = row.GetProperty("pattern").GetString() ?? "";
            var expected = Text(row.GetProperty("out").EnumerateArray()
                .Select(option => (option[0].GetString()!, option[1].GetString()!)));
            Assert.Equal((screen, expected), (screen, Scan(screen, pattern)));
        }

        foreach (var row in golden.RootElement.GetProperty("menu_scan").EnumerateArray())
        {
            var screen = row[0].GetString()!;
            var expected = Text(row[1].EnumerateArray().Select(option => (option[0].GetString()!, option[1].GetString()!)));
            Assert.Equal((screen, expected), (screen, Scan(screen)));
        }
    }

    [Fact]
    public void Numbered_lists_end_lines_where_the_reference_does()
    {
        using var golden = JsonDocument.Parse(File.ReadAllText(TestData.PathTo("screen_golden.json")));
        foreach (var row in golden.RootElement.GetProperty("numbered_lines").EnumerateArray())
        {
            var screen = row[0].GetString()!;
            var expected = Text(row[1].EnumerateArray().Select(item => (item[0].GetString()!, item[1].GetString()!)));
            var actual = Text(Extract.ExtractNumberedList(screen).Select(item => (item.Number, item.Description)));
            Assert.Equal((screen, expected), (screen, actual));
        }
    }

    // Backtracking takes about n^3/6 steps on the first of these, which at this
    // size would run for hours.
    [Theory]
    [InlineData("<A>", "x\ny", "[]")]
    [InlineData("<A>", "\n\ny", "[[\"A\",\"y\"]]")]
    [InlineData("<A> b", "c\nd", "[]")]
    public async Task Long_whitespace_runs_scan_in_linear_time(string head, string tail, string expected)
    {
        var text = head + new string(' ', 50_000) + tail;
        var scan = Task.Run(() => Scan(text));
        Assert.Same(scan, await Task.WhenAny(scan, Task.Delay(TimeSpan.FromSeconds(10))));
        Assert.Equal(expected, await scan);
    }

    [Fact]
    public async Task Many_openers_with_long_runs_scan_in_linear_time()
    {
        var text = string.Concat(Enumerable.Repeat("<A>" + new string(' ', 500), 400)) + "x\ny";
        var scan = Task.Run(() => Scan(text));
        Assert.Same(scan, await Task.WhenAny(scan, Task.Delay(TimeSpan.FromSeconds(10))));
        Assert.Equal("[]", await scan);
    }
}
