//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Collections;
using Provide.Uterm.ServerConfig;

namespace Provide.Uterm.Bridge;

/// <summary>
/// The frames of a worker that go on to the browsers. A worker is not trusted to send
/// them well: each is built anew from the fields it may have, and one with a value that
/// nobody can use is told apart. Python's <c>_build_worker_frame</c>.
/// </summary>
internal static class WorkerFrame
{
    public const string Snapshot = "snapshot";
    public const string Analysis = "analysis";
    public const string Status = "status";

    public static bool Known(object? type) => type is Snapshot or Analysis or Status;

    /// <summary>The frame to hand on, or null and what is <paramref name="wrong"/> with the one sent.</summary>
    public static Dictionary<string, object?>? Build(Dictionary<string, object?> sent, double now, out string wrong)
    {
        wrong = "";
        var built = sent["type"] switch
        {
            Snapshot => BuildSnapshot(sent, now, ref wrong),
            Analysis => new()
            {
                ["type"] = Analysis,
                ["formatted"] = PyValue.Text(sent.GetValueOrDefault("formatted", "")),
                ["raw"] = sent.GetValueOrDefault("raw"),
                ["ts"] = PyValue.Number(sent.GetValueOrDefault("ts"), now),
            },
            _ => BuildStatus(sent, now),
        };
        if (sent["type"] is Snapshot && sent.GetValueOrDefault("ansi_repaint") is string repaint)
            built["ansi_repaint"] = repaint;
        foreach (var (name, value) in built)
        {
            if (wrong.Length == 0 && (Unsendable(name) ?? Unsendable(value)) is { } unsendable) wrong = $"{name}: {unsendable}";
        }

        return wrong.Length == 0 ? built : null;
    }

    private static Dictionary<string, object?> BuildStatus(Dictionary<string, object?> sent, double now)
    {
        var status = new Dictionary<string, object?>(sent);
        status.TryAdd("ts", now);
        return status;
    }

    private static Dictionary<string, object?> BuildSnapshot(Dictionary<string, object?> sent, double now, ref string wrong)
    {
        var cursor = sent.GetValueOrDefault("cursor", new Dictionary<string, object?> { ["x"] = 0L, ["y"] = 0L });
        var prompt = sent.GetValueOrDefault("prompt_detected");
        var tail = sent.GetValueOrDefault("raw_tail");
        if (tail is not (null or string)) wrong = "raw_tail: Input should be a valid string";
        if (prompt is not (null or Dictionary<string, object?>)) wrong = "prompt_detected: Input should be a valid dictionary";
        return new()
        {
            ["type"] = Snapshot,
            ["screen"] = PyValue.Text(sent.GetValueOrDefault("screen", "")),
            ["cursor"] = Cursor(cursor, ref wrong),
            ["cols"] = PyValue.Whole(sent.GetValueOrDefault("cols"), 80, 1),
            ["rows"] = PyValue.Whole(sent.GetValueOrDefault("rows"), 25, 1),
            ["screen_hash"] = PyValue.Text(sent.GetValueOrDefault("screen_hash", "")),
            ["cursor_at_end"] = PyValue.Truth(sent.GetValueOrDefault("cursor_at_end", true)),
            ["has_trailing_space"] = PyValue.Truth(sent.GetValueOrDefault("has_trailing_space", false)),
            ["prompt_detected"] = prompt,
            ["raw_tail"] = tail,
            ["ts"] = PyValue.Number(sent.GetValueOrDefault("ts"), now),
            // Null where a worker does not count, which is not the same as zero.
            ["chunks_read"] = sent.GetValueOrDefault("chunks_read") as long?,
            ["bytes_read"] = sent.GetValueOrDefault("bytes_read") as long?,
        };
    }

    private static Dictionary<string, object?>? Cursor(object? sent, ref string wrong)
    {
        if (sent is null) return null;
        if (sent is not Dictionary<string, object?> given)
        {
            wrong = "cursor: Input should be a valid dictionary";
            return null;
        }

        var cursor = new Dictionary<string, object?>();
        foreach (var (name, value) in given)
        {
            if (LaxValue.Whole(value, out var whole) is { } error) wrong = $"cursor.{name}: {error}";
            cursor[name] = whole;
        }

        return cursor;
    }

    /// <summary>
    /// Why no browser can be sent it, or null: JSON has no way to write a number that is
    /// not finite, and UTF-8 none for half of a character, which JSON has an escape for.
    /// </summary>
    private static string? Unsendable(object? value) => value switch
    {
        double number when !double.IsFinite(number) => "Input should be a finite number",
        string text when Annotation.Annotation.HasLoneSurrogate(text) => "Input should be a valid string",
        Dictionary<string, object?> map => map.Select(one => Unsendable(one.Key) ?? Unsendable(one.Value)).FirstOrDefault(one => one is not null),
        string => null,
        IEnumerable list => list.Cast<object?>().Select(Unsendable).FirstOrDefault(one => one is not null),
        _ => null,
    };
}
