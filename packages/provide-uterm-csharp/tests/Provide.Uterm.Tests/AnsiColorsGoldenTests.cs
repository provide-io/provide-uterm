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
}
