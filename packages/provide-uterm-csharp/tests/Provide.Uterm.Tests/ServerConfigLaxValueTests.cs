//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Tests;

/// <summary>What a value is read as, and what is said of one that cannot be: Pydantic's own answers.</summary>
public sealed class ServerConfigLaxValueTests
{
    /// <summary>Recorded from Pydantic's <c>TypeAdapter(bool | int | float | str).validate_python</c>.</summary>
    private static readonly object?[,] Answers =
        {
            { "Flag", true, true, null },
            { "Flag", false, false, null },
            { "Flag", 0L, false, null },
            { "Flag", 1L, true, null },
            { "Flag", 2L, null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", -1L, null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", 0.0, false, null },
            { "Flag", 1.0, true, null },
            { "Flag", 2.0, null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", 2.5, null, "Input should be a valid boolean" },
            { "Flag", 1e+300, null, "Input should be a valid boolean" },
            { "Flag", double.PositiveInfinity, null, "Input should be a valid boolean" },
            { "Flag", "", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "true", true, null },
            { "Flag", "YES", true, null },
            { "Flag", "n", false, null },
            { "Flag", "off", false, null },
            { "Flag", "0", false, null },
            { "Flag", "1", true, null },
            { "Flag", "2", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", " 1 ", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1_000", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "+5", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "-5", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1.0", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1.5", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1e3", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "-inf", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "nan", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "x", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", new object(), null, "Input should be a valid boolean" },
            { "Flag", null, null, "Input should be a valid boolean" },
            { "Flag", "12345678901234567890123", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", " 1.5 ", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "0x10", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1.", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", ".5", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "1__0", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "_1", null, "Input should be a valid boolean, unable to interpret input" },
            { "Flag", "\u0663", null, "Input should be a valid boolean, unable to interpret input" },
            { "Whole", true, 1L, null },
            { "Whole", false, 0L, null },
            { "Whole", 0L, 0L, null },
            { "Whole", 1L, 1L, null },
            { "Whole", 2L, 2L, null },
            { "Whole", -1L, -1L, null },
            { "Whole", 0.0, 0L, null },
            { "Whole", 1.0, 1L, null },
            { "Whole", 2.0, 2L, null },
            { "Whole", 2.5, null, "Input should be a valid integer, got a number with a fractional part" },
            { "Whole", double.PositiveInfinity, null, "Input should be a finite number" },
            { "Whole", "", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "true", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "YES", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "n", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "off", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "0", 0L, null },
            { "Whole", "1", 1L, null },
            { "Whole", "2", 2L, null },
            { "Whole", " 1 ", 1L, null },
            { "Whole", "1_000", 1000L, null },
            { "Whole", "+5", 5L, null },
            { "Whole", "-5", -5L, null },
            { "Whole", "1.0", 1L, null },
            { "Whole", "1.5", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "1e3", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "-inf", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "nan", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "x", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", new object(), null, "Input should be a valid integer" },
            { "Whole", null, null, "Input should be a valid integer" },
            { "Whole", "12345678901234567890123", 9223372036854775807L, null },
            { "Whole", " 1.5 ", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "0x10", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "1.", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", ".5", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "1__0", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "_1", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Whole", "\u0663", null, "Input should be a valid integer, unable to parse string as an integer" },
            { "Number", true, 1.0, null },
            { "Number", false, 0.0, null },
            { "Number", 0L, 0.0, null },
            { "Number", 1L, 1.0, null },
            { "Number", 2L, 2.0, null },
            { "Number", -1L, -1.0, null },
            { "Number", 0.0, 0.0, null },
            { "Number", 1.0, 1.0, null },
            { "Number", 2.0, 2.0, null },
            { "Number", 2.5, 2.5, null },
            { "Number", 1e+300, 1e+300, null },
            { "Number", double.PositiveInfinity, double.PositiveInfinity, null },
            { "Number", "", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "true", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "YES", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "n", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "off", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "0", 0.0, null },
            { "Number", "1", 1.0, null },
            { "Number", "2", 2.0, null },
            { "Number", " 1 ", 1.0, null },
            { "Number", "1_000", 1000.0, null },
            { "Number", "+5", 5.0, null },
            { "Number", "-5", -5.0, null },
            { "Number", "1.0", 1.0, null },
            { "Number", "1.5", 1.5, null },
            { "Number", "1e3", 1000.0, null },
            { "Number", "-inf", double.NegativeInfinity, null },
            { "Number", "nan", double.NaN, null },
            { "Number", "x", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", new object(), null, "Input should be a valid number" },
            { "Number", null, null, "Input should be a valid number" },
            { "Number", "12345678901234567890123", 1.2345678901234568e+22, null },
            { "Number", " 1.5 ", 1.5, null },
            { "Number", "0x10", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "1.", 1.0, null },
            { "Number", ".5", 0.5, null },
            { "Number", "1__0", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "_1", null, "Input should be a valid number, unable to parse string as a number" },
            { "Number", "\u0663", null, "Input should be a valid number, unable to parse string as a number" },
            { "Text", true, null, "Input should be a valid string" },
            { "Text", false, null, "Input should be a valid string" },
            { "Text", 0L, null, "Input should be a valid string" },
            { "Text", 1L, null, "Input should be a valid string" },
            { "Text", 2L, null, "Input should be a valid string" },
            { "Text", -1L, null, "Input should be a valid string" },
            { "Text", 0.0, null, "Input should be a valid string" },
            { "Text", 1.0, null, "Input should be a valid string" },
            { "Text", 2.0, null, "Input should be a valid string" },
            { "Text", 2.5, null, "Input should be a valid string" },
            { "Text", 1e+300, null, "Input should be a valid string" },
            { "Text", double.PositiveInfinity, null, "Input should be a valid string" },
            { "Text", "", "", null },
            { "Text", "true", "true", null },
            { "Text", "YES", "YES", null },
            { "Text", "n", "n", null },
            { "Text", "off", "off", null },
            { "Text", "0", "0", null },
            { "Text", "1", "1", null },
            { "Text", "2", "2", null },
            { "Text", " 1 ", " 1 ", null },
            { "Text", "1_000", "1_000", null },
            { "Text", "+5", "+5", null },
            { "Text", "-5", "-5", null },
            { "Text", "1.0", "1.0", null },
            { "Text", "1.5", "1.5", null },
            { "Text", "1e3", "1e3", null },
            { "Text", "-inf", "-inf", null },
            { "Text", "nan", "nan", null },
            { "Text", "x", "x", null },
            { "Text", new object(), null, "Input should be a valid string" },
            { "Text", null, null, "Input should be a valid string" },
            { "Text", "12345678901234567890123", "12345678901234567890123", null },
            { "Text", " 1.5 ", " 1.5 ", null },
            { "Text", "0x10", "0x10", null },
            { "Text", "1.", "1.", null },
            { "Text", ".5", ".5", null },
            { "Text", "1__0", "1__0", null },
            { "Text", "_1", "_1", null },
            { "Text", "\u0663", "\u0663", null },
        };

    [Fact]
    public void A_value_is_read_as_pydantic_reads_it()
    {
        for (var row = 0; row < Answers.GetLength(0); row++)
        {
            var (kind, value) = ((string)Answers[row, 0]!, Answers[row, 1]);
            object? read;
            var problem = kind switch
            {
                "Flag" => (LaxValue.Flag(value, out var flag), read = flag).Item1,
                "Whole" => (LaxValue.Whole(value, out var whole), read = whole).Item1,
                "Number" => (LaxValue.Number(value, out var number), read = number).Item1,
                _ => (LaxValue.Text(value, out var text), read = text).Item1,
            };
            Assert.Equal((kind, value, Answers[row, 3]), (kind, value, problem));
            if (problem is null) Assert.Equal((kind, value, Answers[row, 2]), (kind, value, read));
        }
    }

    [Fact]
    public void A_32_bit_number_is_a_number()
    {
        Assert.Null(LaxValue.Whole(5, out var whole));
        Assert.Null(LaxValue.Number(5, out var number));
        Assert.Null(LaxValue.Flag(1, out var flag));
        Assert.Equal((5L, 5.0, true), (whole, number, flag));
    }
}
