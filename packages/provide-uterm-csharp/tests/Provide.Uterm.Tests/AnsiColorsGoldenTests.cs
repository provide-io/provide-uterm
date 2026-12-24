//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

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
}
