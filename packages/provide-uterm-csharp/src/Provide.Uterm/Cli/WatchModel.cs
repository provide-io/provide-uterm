//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Cli;

/// <summary>What a key asks for.</summary>
internal enum WatchKey
{
    Quit,
    Layout,
    Filter,
    Up,
    Down,
    Enter,
    Escape,
}

/// <summary>The headers and the body of a request or of an answer. The body is in base64, if it was sent along.</summary>
internal sealed record WatchContent(List<(string Name, string Value)> Headers, string Body, double Size, bool IsTruncated, bool IsBinary)
{
    internal static WatchContent Of(IReadOnlyDictionary<string, object?> frame) => new(
        frame.GetValueOrDefault("headers") is IReadOnlyDictionary<string, object?> headers ? [.. headers.Select(one => (one.Key, WatchModel.Text(one.Value)))] : [],
        WatchModel.Text(frame.GetValueOrDefault("body_b64")),
        Math.Truncate(WatchModel.Number(frame.GetValueOrDefault("body_size"))),
        frame.GetValueOrDefault("body_truncated") is true,
        frame.GetValueOrDefault("body_binary") is true);

    /// <summary>About how much memory it takes.</summary>
    internal long Weight => Body.Length + Headers.Sum(one => (long)one.Name.Length + one.Value.Length);
}

internal sealed record WatchAnswer(double Status, string Text, double DurationMs, WatchContent Content);

/// <summary>A request and, once there is one, its answer.</summary>
internal sealed class WatchExchange(string id, string method, string url, WatchContent request)
{
    internal string Id => id;

    internal string Method => method;

    internal string Url => url;

    internal WatchContent Request => request;

    internal WatchAnswer? Answer { get; set; }

    internal long Weight => id.Length + method.Length + url.Length + request.Weight + (Answer is { } answer ? answer.Text.Length + answer.Content.Weight : 0);
}

/// <summary>Reads what is said about HTTP out of the messages for a viewer, where it is among terminal output.</summary>
internal sealed class HttpFrames
{
    private readonly ControlFrameDecoder _decoder = new();

    internal List<Dictionary<string, object?>> Read(string message)
    {
        try
        {
            return [.. _decoder.Feed(message).OfType<ControlChunk>().Select(one => one.Control).Where(one => one.GetValueOrDefault("_channel") is "http")];
        }
        catch (ProtocolException)
        {
            // Nothing of a message that makes no sense is taken. The next may.
            return [];
        }
    }
}

/// <summary>What <c>uterm watch</c> knows: the exchanges it has seen, and which of them is looked at.</summary>
internal sealed class WatchModel(string tunnelId, string layout)
{
    /// <summary>Exchanges that are kept, and their characters. The oldest go first; the reference keeps them all.</summary>
    internal const int MostExchanges = 5000;

    private const long MostWeight = 64L << 20;

    /// <summary>Where the details of a request are: below the requests, beside them, or on their own.</summary>
    internal static readonly string[] Layouts = ["horizontal", "vertical", "modal"];

    /// <summary>The methods the filter steps through. The first is none.</summary>
    private static readonly string[] Methods = ["", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

    private readonly List<WatchExchange> _exchanges = [];
    private long _weight;
    private bool _isOpen;
    private (WatchExchange Exchange, WatchAnswer? Answer, List<string> Lines)? _details;

    internal string TunnelId => tunnelId;

    internal string Layout { get; private set; } = layout;

    /// <summary>Requests seen, with those that are no longer kept.</summary>
    internal int Requests { get; private set; }

    /// <summary>The place of the exchange that is looked at, among those the filter leaves.</summary>
    internal int Cursor { get; set; }

    /// <summary>The first line that is shown of its details, when they are on their own.</summary>
    internal int Scroll { get; private set; }

    internal string Filter { get; private set; } = "";

    /// <summary>Whether the tunnel can be seen, and if not why, when that is known.</summary>
    internal bool IsConnected { get; set; }

    internal string Trouble { get; set; } = "";

    internal int Columns { get; set; } = 80;

    internal int Rows { get; set; } = 24;

    internal bool IsOver { get; private set; }

    internal static string Text(object? value) => value switch
    {
        string text => text,
        int or long or double => Convert.ToString(value, CultureInfo.InvariantCulture)!,
        _ => "",
    };

    internal static double Number(object? value) => value is int or long or double ? Convert.ToDouble(value, CultureInfo.InvariantCulture) : 0;

    /// <summary>Those that the filter leaves.</summary>
    internal List<WatchExchange> Shown() => _exchanges.FindAll(Passes);

    private bool Passes(WatchExchange one) => Filter.Length == 0 || one.Method == Filter;

    /// <summary>The one that is looked at in full, as lines. A body is not decoded again for every key.</summary>
    internal List<string>? Details()
    {
        if (Shown().ElementAtOrDefault(Cursor) is not { } exchange) return null;
        if (_details is not { } known || known.Exchange != exchange || known.Answer != exchange.Answer)
        {
            known = (exchange, exchange.Answer, WatchView.DetailLines(exchange));
            _details = known;
        }

        return known.Lines;
    }

    /// <summary>The details, when they have the screen to themselves.</summary>
    internal List<string>? Alone() => Layout == "modal" && _isOpen ? Details() : null;

    private static string After(string[] all, string one) => all[(Array.IndexOf(all, one) + 1) % all.Length];

    internal void Press(WatchKey key)
    {
        switch (key)
        {
            case WatchKey.Quit:
                IsOver = true;
                break;
            case WatchKey.Layout:
                Layout = After(Layouts, Layout);
                break;
            case WatchKey.Filter:
                Filter = After(Methods, Filter);
                if (Cursor >= Shown().Count) Cursor = 0;
                break;
            case WatchKey.Enter:
                (_isOpen, Scroll) = (Layout == "modal", 0);
                break;
            case WatchKey.Escape:
                _isOpen = false;
                break;
            default:
                var step = key == WatchKey.Up ? -1 : 1;
                if (Alone() is { } alone) Scroll = Math.Clamp(Scroll + step, 0, alone.Count - 1);
                else Cursor = Math.Max(0, Math.Min(Cursor + step, Shown().Count - 1));
                break;
        }
    }

    /// <summary>
    /// Take in one message. One that is neither a request nor the answer to one that is kept
    /// changes nothing.
    /// </summary>
    internal void Take(IReadOnlyDictionary<string, object?> frame)
    {
        var id = Text(frame.GetValueOrDefault("id"));
        var type = frame.GetValueOrDefault("type") as string;
        if (type == "http_req")
        {
            var exchange = new WatchExchange(id, Text(frame.GetValueOrDefault("method")), Text(frame.GetValueOrDefault("url")), WatchContent.Of(frame));
            Requests++;
            _weight += exchange.Weight;
            _exchanges.Add(exchange);
        }
        else if (type == "http_res" && _exchanges.FindLast(one => one.Id == id) is { } asked)
        {
            _weight -= asked.Weight;
            asked.Answer = new(
                Math.Truncate(Number(frame.GetValueOrDefault("status"))),
                Text(frame.GetValueOrDefault("status_text")),
                Number(frame.GetValueOrDefault("duration_ms")),
                WatchContent.Of(frame));
            _weight += asked.Weight;
        }

        while (_exchanges.Count > MostExchanges || _weight > MostWeight)
        {
            var oldest = _exchanges[0];
            _exchanges.RemoveAt(0);
            _weight -= oldest.Weight;
            // It stays on the one it is on.
            if (Passes(oldest)) Cursor = Math.Max(0, Cursor - 1);
        }
    }
}
