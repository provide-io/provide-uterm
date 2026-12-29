//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.RegularExpressions;
using Provide.Uterm.Hub;

namespace Provide.Uterm.Patterns;

/// <summary>
/// The patterns that callers give: to choose events by, or to wait for on a screen.
/// Port of the reference's <c>server/_patterns.py</c>.
/// </summary>
/// <remarks>
/// Whoever may watch a session would otherwise choose how long the server spends on
/// each of its events. So a pattern is taken only if it cannot take long, whatever it
/// is searched for in, and the text that it is searched for in has a limit too.
/// </remarks>
internal static class BoundedPattern
{
    /// <summary>The longest pattern that events are chosen by.</summary>
    public const int DefaultMaxLength = 256;

    /// <summary>The longest pattern that a prompt or an error is looked for with.</summary>
    public const int MaxExpectedLength = 200;

    /// <summary>The longest text that a pattern is searched for in.</summary>
    public const int MaxSearchedChars = 8192;

    /// <summary>For a pattern that takes long all the same.</summary>
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(1);

    /// <summary>Compile a pattern that cannot take long.</summary>
    /// <exception cref="ArgumentException">What is wrong with any other.</exception>
    public static Regex Compile(string pattern, int maxLength, PatternFlags flags = PatternFlags.None) =>
        new(PatternWriter.Write(Read(pattern, maxLength, flags)), RegexOptions.Compiled | RegexOptions.CultureInvariant, Patience);

    /// <summary>Compile what a prompt or an error is looked for with, or null for none.</summary>
    /// <exception cref="ArgumentException">What is wrong with it.</exception>
    public static Regex? CompileExpected(string? pattern, PatternFlags flags = PatternFlags.None)
    {
        if (string.IsNullOrEmpty(pattern)) return null;
        if (CodePoints.Count(pattern) > MaxExpectedLength) throw new ArgumentException("expect_regex too long");
        try
        {
            return Compile(pattern, MaxExpectedLength, flags);
        }
        catch (CostlyPatternException error)
        {
            throw new ArgumentException("unsafe expect_regex: " + error.Message, error);
        }
        catch (InvalidPatternException error)
        {
            throw new ArgumentException("invalid expect_regex: " + error.Said, error);
        }
    }

    /// <summary>Read a pattern that cannot take long.</summary>
    /// <exception cref="ArgumentException">What is wrong with any other.</exception>
    public static ParsedPattern Read(string pattern, int maxLength, PatternFlags flags = PatternFlags.None)
    {
        if (CodePoints.Count(pattern) > maxLength) throw new ArgumentException($"longer than {maxLength} characters");
        var parsed = PatternParser.Parse(pattern, flags);
        StepCount.RefuseCostly(parsed);
        return parsed;
    }

    /// <summary>Whether a pattern is found in the first part of a text; one that cannot be judged in time is not.</summary>
    public static bool IsAtTheBeginningOf(Regex pattern, string text, int maxChars = MaxSearchedChars) =>
        IsIn(pattern, text, 0, Math.Min(text.Length, maxChars)) is not null;

    /// <summary>Whether a pattern is found in the last part of a screen, where a prompt is.</summary>
    public static bool IsAtTheEndOf(Regex pattern, string screen) =>
        IsIn(pattern, screen, Math.Max(0, screen.Length - MaxSearchedChars), screen.Length) is not null;

    /// <summary>Whether a pattern is found in an output, which may be much longer than what is searched at once.</summary>
    /// <remarks>The pieces overlap by half, and others go on between them.</remarks>
    public static async Task<bool> IsInOutputAsync(Regex pattern, string output)
    {
        for (var begin = 0; ; begin += MaxSearchedChars / 2)
        {
            var end = Math.Min(begin + MaxSearchedChars, output.Length);
            // The end of a piece is not the end of the output, though "$" finds it there.
            if (IsIn(pattern, output, begin, end) is { } found && (found < end || end == output.Length)) return true;
            if (end == output.Length) return false;
            await Task.Yield();
        }
    }

    /// <summary>Where the first match between two places ends, or null for none.</summary>
    private static int? IsIn(Regex pattern, string text, int begin, int end)
    {
        try
        {
            foreach (var match in pattern.EnumerateMatches(text.AsSpan(0, end), begin)) return match.Index + match.Length;
        }
        catch (RegexMatchTimeoutException)
        {
            // Not judged is not found.
        }

        return null;
    }
}
