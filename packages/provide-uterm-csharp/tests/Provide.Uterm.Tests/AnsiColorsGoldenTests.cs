//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.Ansi;

namespace Provide.Uterm.Tests;

/// <summary>
/// The color palette and the BBS dialects against the Python reference. Inline
/// expectations come from provide.uterm.ansi, the same values the Go port's
/// ansi tests pin.
/// </summary>
public class AnsiColorsGoldenTests
{
    [Theory]
    [InlineData("\u001b[94m", "\u001b[38;5;39m")]
    [InlineData("\u001b[104m", "\u001b[48;5;39m")]
    [InlineData("{P12}", "{F39}")]
    public void Bright_blue_is_xterm_39(string input, string expected) =>
        Assert.Equal(expected, Upgrade.UpgradeTo256(input));

    // upgrade_to_truecolor with palette=list(range(16)).
    [Theory]
    [InlineData("\u001b[31m", "\u001b[38;2;235;77;77m")]
    [InlineData("\u001b[34m", "\u001b[38;2;64;128;255m")]
    [InlineData("\u001b[35m", "\u001b[38;2;224;48;224m")]
    [InlineData("\u001b[91m", "\u001b[38;2;255;0;0m")]
    [InlineData("\u001b[94m", "\u001b[38;2;0;175;255m")]
    public void Base_palette_entries_carry_the_contrast_lift(string input, string expected) =>
        Assert.Equal(expected, Upgrade.UpgradeToTruecolor(input, Enumerable.Range(0, 16).ToArray()));

    [Theory]
    [InlineData("\u001b[1;31m", "\u001b[1;38;5;196m", "\u001b[1;38;2;255;0;0m")]
    [InlineData("\u001b[31;1m", "\u001b[38;5;196;1m", "\u001b[38;2;255;0;0;1m")]
    [InlineData("\u001b[1;91m", "\u001b[1;38;5;196m", "\u001b[1;38;2;255;0;0m")]
    [InlineData("\u001b[1;30;47m", "\u001b[1;38;5;244;48;5;252m", "\u001b[1;38;2;128;128;128;48;2;208;208;208m")]
    [InlineData("\u001b[01;31m", "\u001b[1;38;5;160m", "\u001b[1;38;2;215;0;0m")]
    [InlineData("\u001b[1;42m", "\u001b[1;48;5;34m", "\u001b[1;48;2;0;175;0m")]
    public void Bold_foreground_takes_the_bright_entry(string input, string to256, string truecolor)
    {
        Assert.Equal(to256, Upgrade.UpgradeTo256(input));
        Assert.Equal(truecolor, Upgrade.UpgradeToTruecolor(input));
    }

    // Python's \d matches any Unicode decimal digit and int() reads it. Pipe
    // codes match them too but look the literal text up, so they stay verbatim.
    [Theory]
    [InlineData("{F\u0661\u0662\u0663}", "\u001b[38;5;123m", null, null)]
    [InlineData("{P\u0663}", "\u001b[33m", "{F184}", "\u001b[38;2;215;215;0m")]
    [InlineData("{B\uff11\uff12}", "\u001b[48;5;12m", null, null)]
    [InlineData("{F1\u0662}", "\u001b[38;5;12m", null, null)]
    [InlineData("{T\U0001d7ce}", "\u001b[40m", "{B0}", "\u001b[48;2;0;0;0m")]
    [InlineData("{P\U0001d7d7\U0001d7d7\U0001d7d7}", "\u001b[37m", "{F252}", "\u001b[38;2;208;208;208m")]
    [InlineData("{P\u0661\u0666}", "\u001b[30m", "{F0}", "\u001b[38;2;0;0;0m")]
    [InlineData("{F\u00b2}", null, null, null)]
    [InlineData("{F1234}", null, null, null)]
    [InlineData("{P\u00b2}", null, null, null)]
    [InlineData("{Px}", null, null, null)]
    [InlineData("{T1234}", null, null, null)]
    [InlineData("{F1 }", null, null, null)]
    [InlineData("|\u0661\u0662", null, null, null)]
    public void Unicode_decimal_digits_name_a_color(string input, string? normalized, string? to256, string? truecolor)
    {
        Assert.Equal(normalized ?? input, ColorDialectRegistry.NormalizeColors(input));
        Assert.Equal(to256 ?? input, Upgrade.UpgradeTo256(input));
        Assert.Equal(truecolor ?? input, Upgrade.UpgradeToTruecolor(input));
    }

    // Replays testdata/ansi_golden.json, generated from the Python reference.
    [Theory]
    [InlineData("extended_tokens")]
    [InlineData("tilde_codes")]
    [InlineData("brace_tokens")]
    [InlineData("pipe_codes")]
    [InlineData("normalize")]
    [InlineData("upgrade_256")]
    [InlineData("upgrade_truecolor")]
    public void Golden_text_transforms(string section)
    {
        Func<string, string> transform = section switch
        {
            "extended_tokens" => Dialects.HandleExtendedTokens,
            "tilde_codes" => Dialects.HandleTildeCodes,
            "brace_tokens" => Dialects.HandleBraceTokens,
            "pipe_codes" => Dialects.HandlePipeCodes,
            "normalize" => ColorDialectRegistry.NormalizeColors,
            "upgrade_256" => text => Upgrade.UpgradeTo256(text),
            _ => text => Upgrade.UpgradeToTruecolor(text),
        };
        using var golden = Golden();
        foreach (var row in golden.RootElement.GetProperty(section).EnumerateArray())
        {
            var text = row.GetProperty("text").GetString()!;
            Assert.Equal((text, row.GetProperty("out").GetString()), (text, transform(text)));
        }
    }

    [Fact]
    public void Golden_palettes()
    {
        using var golden = Golden();
        var constants = golden.RootElement.GetProperty("constants");
        Assert.Equal(
            constants.GetProperty("DEFAULT_PALETTE").EnumerateArray().Select(v => v.GetInt32()),
            AnsiConstants.DefaultPalette);
        Assert.Equal(
            constants.GetProperty("DEFAULT_RGB").EnumerateArray().Select(ReadRgb),
            AnsiConstants.DefaultRgb);
        foreach (var row in golden.RootElement.GetProperty("color256_to_rgb").EnumerateArray())
        {
            Assert.Equal(ReadRgb(row.GetProperty("rgb")), AnsiConstants.Color256ToRgb(row.GetProperty("index").GetInt32()));
        }
    }

    private static RgbColor ReadRgb(JsonElement rgb) => new(rgb[0].GetInt32(), rgb[1].GetInt32(), rgb[2].GetInt32());

    private static JsonDocument Golden() => JsonDocument.Parse(File.ReadAllText(TestData.PathTo("ansi_golden.json")));
}
