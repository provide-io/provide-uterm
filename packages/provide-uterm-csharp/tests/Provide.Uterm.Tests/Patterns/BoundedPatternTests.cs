//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Provide.Uterm.Patterns;
using static Provide.Uterm.Tests.SecurityCorpus;

namespace Provide.Uterm.Tests.Patterns;

/// <summary>
/// Which patterns may take too long, against testdata/pattern_safety_golden.json, a copy
/// of the TypeScript corpus that gen_pattern_safety_golden.py records from Python; and how
/// much of a text a pattern is searched for in.
/// </summary>
public sealed class BoundedPatternTests
{
    [Theory]
    [InlineData("patterns", 108)]
    [InlineData("prompts", 76)]
    [InlineData("random", 400)]
    public void A_pattern_is_refused_as_in_the_reference(string section, int rows)
    {
        foreach (var row in Rows("pattern_safety_golden.json", section, rows))
        {
            var pattern = Text(row, "pattern")!;
            var flags = PatternReadingTests.FlagsOf(row.TryGetProperty("flags", out var letters) ? letters.GetString()! : "");
            var refused = Record.Exception(() => BoundedPattern.Compile(pattern, BoundedPattern.DefaultMaxLength, flags));
            Assert.Equal((pattern, Text(row, "error")), (pattern, refused?.Message));
        }
    }

    [Fact]
    public void A_pattern_that_is_searched_for_from_the_beginning_of_a_line_may_take_more()
    {
        const string prompt = ".*foo.*bar";
        Assert.Throws<CostlyPatternException>(() => BoundedPattern.Read(prompt, 200));
        BoundedPattern.Read("^" + prompt, 200, PatternFlags.Multiline);
        BoundedPattern.Read(@"\A" + prompt, 200);
    }

    [Fact]
    public void A_screen_is_looked_at_from_its_end_and_where_that_begins_is_no_line()
    {
        var pattern = BoundedPattern.Compile("^x", 200, PatternFlags.Multiline);
        var rest = new string('.', BoundedPattern.MaxSearchedChars - 1);
        Assert.False(BoundedPattern.IsAtTheEndOf(pattern, "." + "x" + rest));
        Assert.True(BoundedPattern.IsAtTheEndOf(pattern, "\n" + "x" + rest));
        Assert.False(BoundedPattern.IsAtTheEndOf(pattern, "\n" + "x" + rest + "."));
    }

    [Theory]
    [InlineData("x", 0, 1, true)]
    [InlineData("x", 8191, 0, true)]
    [InlineData("x", 8191, 1, true)]
    [InlineData("x", 20_000, 9_000, true)]
    [InlineData("a", 20_000, 9_000, false)]
    [InlineData("x$", 8191, 1, false)] // the end of a piece is not the end of the output
    [InlineData("x$", 8191, 0, true)]
    [InlineData("x$", 20_000, 0, true)]
    [InlineData("^x", 4096, 5_000, false)] // nor is its beginning that of a line
    public async Task An_output_is_searched_piece_by_piece(string pattern, int before, int after, bool found)
    {
        var output = new string('.', before) + "x" + new string('.', after);
        Assert.Equal(found, await BoundedPattern.IsInOutputAsync(BoundedPattern.Compile(pattern, 200), output));
    }

    [Fact]
    public async Task What_cannot_be_judged_in_time_is_not_found()
    {
        var slow = new Regex("^(a+)+$", RegexOptions.None, TimeSpan.FromMilliseconds(1));
        var text = new string('a', 60) + "!";
        Assert.False(BoundedPattern.IsAtTheBeginningOf(slow, text));
        Assert.False(BoundedPattern.IsAtTheEndOf(slow, text));
        Assert.False(await BoundedPattern.IsInOutputAsync(slow, text));
    }

    [Fact]
    public void Only_the_first_part_of_an_event_is_looked_at()
    {
        var pattern = BoundedPattern.Compile("x$", 200);
        Assert.True(BoundedPattern.IsAtTheBeginningOf(pattern, "..x.", 3));
        Assert.False(BoundedPattern.IsAtTheBeginningOf(pattern, "..x.", 2));
    }
}
