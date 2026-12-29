//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;

namespace Provide.Uterm.Colors;

public enum ColorMode
{
    Passthrough,
    Mode256,
    Mode16,
}

public static class ColorModes
{
    public const string Passthrough = "passthrough";
    public const string Mode256 = "256";
    public const string Mode16 = "16";

    public static ColorMode Parse(string mode) => mode switch
    {
        Passthrough => ColorMode.Passthrough,
        Mode256 => ColorMode.Mode256,
        _ => ColorMode.Mode16,
    };

    internal static string NameOf(ColorMode mode) => mode switch
    {
        ColorMode.Passthrough => Passthrough,
        ColorMode.Mode256 => Mode256,
        _ => Mode16,
    };

    /// <summary>
    /// What a terminal can show that calls itself <paramref name="term"/>, or null if that says
    /// nothing. Port of <c>derive_colormode</c>.
    /// </summary>
    internal static ColorMode? OfTerminal(string term, string colorTerm)
    {
        var name = term.Trim().ToLowerInvariant();
        if (colorTerm.Trim().ToLowerInvariant() is "truecolor" or "24bit"
            || name.EndsWith("-direct", StringComparison.Ordinal)
            || name.EndsWith("-truecolor", StringComparison.Ordinal))
        {
            return ColorMode.Passthrough;
        }

        if (name.EndsWith("-256color", StringComparison.Ordinal)) return ColorMode.Mode256;
        return name is "xterm" or "vt100" or "vt102" or "vt220" or "ansi" or "linux" or "dumb" ? ColorMode.Mode16 : null;
    }

    public static string ApplyColorMode(string data, ColorMode mode) => mode switch
    {
        ColorMode.Passthrough => data,
        ColorMode.Mode256 => Downgrade.DowngradeTo256(data),
        _ => Downgrade.DowngradeTo16(data),
    };

    public static string ApplyColorMode(string data, string mode) => ApplyColorMode(data, Parse(mode));

    public static byte[] ApplyColorModeBytes(byte[] data, ColorMode mode)
    {
        if (mode == ColorMode.Passthrough)
        {
            return data;
        }

        var target = mode == ColorMode.Mode256 ? ColorMode.Mode256 : ColorMode.Mode16;
        // Latin-1 one-to-one: run SGR regex over string form of bytes.
        var latin1 = Encoding.GetEncoding("ISO-8859-1");
        var text = latin1.GetString(data);
        var rewritten = Sgr.SgrRegexp.Replace(text, m => Sgr.RewriteParams(m.Groups[1].Value, target));
        return latin1.GetBytes(rewritten);
    }

    public static byte[] ApplyColorModeBytes(byte[] data, string mode) =>
        ApplyColorModeBytes(data, Parse(mode));
}
