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
}
