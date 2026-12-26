//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using Provide.Uterm.TunnelClient;
using Provide.Uterm.Vt;

namespace Provide.Uterm.Cli;

/// <summary>How <c>uterm watch</c> looks. Plain text: what a request says is shown, and never acted on by the terminal.</summary>
internal static class WatchView
{
    /// <summary>Lines that are neither requests nor details: the title, the names of the columns, the gap and the status.</summary>
    private const int FrameLines = 4;

    /// <summary>Cells of a request's URL that are shown in the list.</summary>
    private const int UrlWidth = 40;

    /// <summary>Cells of the list when the details are beside it: half of them, and enough for a URL to be told from others.</summary>
    private const int HalfWidth = 50;

    /// <summary>Cells of the list that are not the URL's.</summary>
    private const int OtherColumns = 35;

    private const string Missing = "\ufffd";
    private const string Dash = "\u2014";
    private const string Ellipsis = "\u2026";
    private const string Beside = "\u2502";

    /// <summary>
    /// Text that shows itself: whatever says how to show something, and is nothing to show, has a
    /// mark in its place. That is controls, marks of direction, ends of lines and half characters.
    /// </summary>
    private static string Visible(string text)
    {
        var shown = new StringBuilder();
        foreach (var one in text.Replace("\t", "    ", StringComparison.Ordinal).EnumerateRunes())
        {
            var isUnseen = Rune.GetUnicodeCategory(one) is UnicodeCategory.Control or UnicodeCategory.Format or UnicodeCategory.Surrogate
                or UnicodeCategory.PrivateUse or UnicodeCategory.OtherNotAssigned or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator;
            shown.Append(isUnseen ? Missing : one.ToString());
        }

        return shown.ToString();
    }

    private static int WidthOf(Rune one) => Math.Max(0, Wcwidth.RuneWidth(one.Value));

    /// <summary><paramref name="text"/> in at most so many cells, with an ellipsis if some of it is missing.</summary>
    internal static string Cut(string text, int width)
    {
        var used = 0;
        var fits = new StringBuilder();
        foreach (var one in text.EnumerateRunes())
        {
            used += WidthOf(one);
            if (used > width) return width < 1 ? "" : fits + Ellipsis;
            // Whether the ellipsis still has its cell after this one.
            if (used < width) fits.Append(one.ToString());
        }

        return text;
    }

    /// <summary><paramref name="text"/> in exactly so many cells.</summary>
    private static string Cell(string text, int width)
    {
        var cut = Cut(Visible(text), width);
        return cut + new string(' ', width - cut.EnumerateRunes().Sum(WidthOf));
    }

    private static string Row(string marker, string method, string url, int urlWidth, string status = "...", string duration = "-", string size = "-") =>
        $"{marker} {Cell(method, 7)} {Cell(url, urlWidth)} {Cell(status, 6)} {Cell(duration, 8)} {size}";

    private static string RowOf(string marker, WatchExchange one, int urlWidth) => one.Answer is { } answer
        ? Row(marker, one.Method, one.Url, urlWidth, Whole(answer.Status), Whole(answer.DurationMs) + "ms", HttpTraffic.HumanSize(answer.Content.Size))
        : Row(marker, one.Method, one.Url, urlWidth);

    private static string Whole(double number) => Math.Round(number, MidpointRounding.ToEven).ToString("F0", CultureInfo.InvariantCulture);

    /// <summary>The body as text, or what is known of one that did not come along.</summary>
    private static string BodyOf(WatchContent content)
    {
        if (content.Body.Length > 0)
        {
            var held = new byte[content.Body.Length];
            return !content.Body.Any(char.IsWhiteSpace) && Convert.TryFromBase64String(content.Body, held, out var count)
                ? Encoding.UTF8.GetString(held, 0, count)
                : "(decode error)";
        }

        return content.IsTruncated || content.IsBinary ? $"({(content.IsTruncated ? "truncated" : "binary")}, {HttpTraffic.HumanSize(content.Size)})" : "";
    }

    private static IEnumerable<string> ContentLines(string kind, WatchContent content)
    {
        IEnumerable<string> lines = ["", $"{kind} Headers", .. content.Headers.Select(one => $"  {Visible($"{one.Name}: {one.Value}")}")];
        var body = BodyOf(content);
        return body.Length == 0 ? lines : lines.Concat(["", $"{kind} Body", .. body.ReplaceLineEndings("\n").Split('\n').Select(Visible)]);
    }

    /// <summary>A request and its answer in full.</summary>
    internal static List<string> DetailLines(WatchExchange one)
    {
        List<string> lines = [Visible($"{one.Method} {one.Url}")];
        if (one.Answer is { } answer) lines.Add(Visible($"{Whole(answer.Status)} {answer.Text} {Dash} {Whole(answer.DurationMs)}ms"));
        lines.AddRange(ContentLines("Request", one.Request));
        if (one.Answer is { } said) lines.AddRange(ContentLines("Response", said.Content));
        return lines;
    }

    private static string StatusBar(WatchModel model)
    {
        var connection = model.IsConnected ? "Connected" : "Disconnected" + (model.Trouble.Length > 0 ? $" ({Visible(model.Trouble)})" : "");
        return $" {model.TunnelId}  {connection}  {model.Requests} requests  layout={model.Layout}"
            + $"  filter={(model.Filter.Length > 0 ? model.Filter : "ALL")}  [l]ayout [f]ilter [q]uit";
    }

    private static List<string> LinesOf(WatchModel model)
    {
        if (model.Alone() is { } alone)
            return [.. alone.Skip(model.Scroll).Take(Math.Max(1, model.Rows - 1)), " [j] down [k] up [esc] back [q]uit"];

        var details = model.Layout == "modal" ? [] : model.Details() ?? ["(select a request)"];
        var isBeside = model.Layout == "vertical";
        var width = Math.Max(HalfWidth, model.Columns / 2);
        var urlWidth = isBeside ? width - OtherColumns : UrlWidth;
        // Half of the room is the list's, and whatever the details leave.
        var room = Math.Max(0, model.Rows - FrameLines + (isBeside ? 1 : 0));
        var height = Math.Max(1, isBeside ? room : Math.Max(room / 2, room - details.Count));
        // The one that is looked at is never out of sight.
        var first = Math.Max(0, model.Cursor + 1 - height);
        var list = model.Shown().Skip(first).Take(height).Select((one, at) => RowOf(first + at == model.Cursor ? ">" : " ", one, urlWidth)).ToList();
        if (list.Count == 0) list.Add("  (no requests)");
        list.Insert(0, Row(" ", "Method", "URL", urlWidth, "Status", "Dur", "Size"));
        List<string> lines = [$"uterm watch {Dash} {model.TunnelId}"];
        if (isBeside)
        {
            var shown = details.Take(height + 1).ToList();
            for (var at = 0; at < Math.Max(list.Count, shown.Count); at++)
                lines.Add($"{Cell(list.ElementAtOrDefault(at) ?? "", width)} {Beside} {shown.ElementAtOrDefault(at)}".TrimEnd());
        }
        else
        {
            lines.AddRange([.. list, "", .. details.Take(Math.Max(0, room - list.Count + 1))]);
        }

        lines.Add(StatusBar(model));
        return lines;
    }

    /// <summary>The view as lines. None is wider than the terminal, and there are no more than it has.</summary>
    internal static List<string> Render(WatchModel model) => [.. LinesOf(model).Take(model.Rows).Select(line => Cut(line, model.Columns))];
}
