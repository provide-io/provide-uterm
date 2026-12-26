//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Provide.Uterm.Bridge;
using Provide.Uterm.ControlChannel;

namespace Provide.Uterm.Shell;

/// <summary>What a command cannot go on with; its text is what the user is told.</summary>
internal sealed class ShellCommandException(string message) : Exception(message);

/// <summary>
/// The commands that ask the web: <c>fetch</c>, <c>render</c> and <c>cast</c>. Python's
/// modules of those names in <c>shell/commands</c>.
/// </summary>
internal static partial class WebCommands
{
    public const int MaxCols = 1000;
    public const int MaxRows = 500;
    public const double MaxFps = 1000.0;
    public const int MaxRecordingFrames = 1_000_000;
    private const double DefaultFps = 15.0;
    private const int ShownChars = 800;
    private const int ReadBytes = 4096;

    private const string FetchUsage = "usage: fetch [-X METHOD] <url> [body]";
    private const string CastUsage = "usage: cast [--fps N] [--loop] <url>";
    private const string RenderUsage =
        "usage: render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>";

    /// <summary>What the flags of <c>render</c> and <c>cast</c> say.</summary>
    private sealed class Asked
    {
        public string Url { get; set; } = "";
        public string Mode { get; set; } = "truecolor";
        public int Cols { get; set; } = 80;
        public int Rows { get; set; } = 24;
        public double? Fps { get; set; }
        public bool Loop { get; set; }
    }

    public static async Task<ShellResult> CmdFetchAsync(HttpClient client, string arg, CancellationToken ct)
    {
        var method = "GET";
        var rest = arg;
        if (rest == "-X" || rest.StartsWith("-X ", StringComparison.Ordinal) || rest.StartsWith("-X\t", StringComparison.Ordinal))
        {
            var parts = StrUtil.PySplit1(rest[2..]);
            if (parts is null) return Error(FetchUsage);
            method = parts[0].ToUpperInvariant();
            rest = parts.Length > 1 ? parts[1] : "";
        }

        if (StrUtil.PySplit1(rest) is not { } asked) return Error(FetchUsage);
        ShellAnswer answer;
        try
        {
            answer = await ShellHttp.RequestAsync(
                client, method, asked[0], asked.Length > 1 ? asked[1] : null, ReadBytes, ShellHttp.FetchTimeout, ct)
                .ConfigureAwait(false);
        }
        catch (Exception ex) when (!ct.IsCancellationRequested)
        {
            return Error(ex.Message);
        }

        var text = Encoding.UTF8.GetString(answer.Body).EnumerateRunes().ToList();
        var preview = string.Concat(text.Take(ShownChars)).Replace("\n", "\r\n", StringComparison.Ordinal);
        var color = answer.Status switch { < 400 => ShellOutput.Green, < 500 => ShellOutput.Yellow, _ => ShellOutput.Red };
        return ShellResult.OfText(
            $"{color}HTTP {answer.Status}{ShellOutput.Reset}\r\n{preview}{(text.Count > ShownChars ? " …" : "")}\r\n"
            + ShellOutput.Prompt);
    }

    public static async Task<ShellResult> CmdRenderAsync(
        HttpClient client,
        Func<byte[], int, int, string, (IReadOnlyList<string> Frames, double Fps)>? renderImage,
        string arg,
        CancellationToken ct)
    {
        byte[] data;
        Asked asked;
        try
        {
            asked = Flags(arg, RenderUsage, sized: true);
            data = await DownloadAsync(client, asked.Url, ct).ConfigureAwait(false);
        }
        catch (ShellCommandException ex)
        {
            return Error(ex.Message);
        }

        if (renderImage is null) return Error("cannot decode image: no renderer configured");
        IReadOnlyList<string> frames;
        double fps;
        try
        {
            (frames, fps) = renderImage(data, asked.Cols, asked.Rows, asked.Mode);
        }
        catch (Exception ex)
        {
            return Error("cannot decode image: " + ex.Message);
        }

        fps = asked.Fps ?? Math.Min(fps, MaxFps);
        if (frames.Count == 0) return Error("empty image");
        return frames.Count == 1 || fps <= 0
            ? ShellResult.OfText(frames[0] + ShellOutput.Prompt)
            : ShellResult.OfAnimated(new AnimatedResult { Frames = frames, Fps = fps, Loop = asked.Loop });
    }

    public static async Task<ShellResult> CmdCastAsync(HttpClient client, string arg, CancellationToken ct)
    {
        try
        {
            var asked = Flags(arg, CastUsage, sized: false);
            var fps = asked.Fps ?? DefaultFps;
            var recording = await DownloadAsync(client, asked.Url, ct).ConfigureAwait(false);
            return ShellResult.OfAnimated(new AnimatedResult { Frames = Cut(recording, fps), Fps = fps, Loop = asked.Loop });
        }
        catch (ShellCommandException ex)
        {
            return Error(ex.Message);
        }
    }

    private static ShellResult Error(string message) =>
        ShellResult.OfText(ShellOutput.ErrorMsg(message) + ShellOutput.Prompt);

    private static async Task<byte[]> DownloadAsync(HttpClient client, string url, CancellationToken ct)
    {
        try
        {
            return await ShellHttp.DownloadAsync(client, url, ct).ConfigureAwait(false);
        }
        catch (Exception ex) when (!ct.IsCancellationRequested)
        {
            throw new ShellCommandException("cannot fetch: " + ex.Message);
        }
    }

    /// <summary>Read the flags; <paramref name="sized"/> for those that only a picture has.</summary>
    private static Asked Flags(string arg, string usage, bool sized)
    {
        var asked = new Asked();
        var tokens = StrUtil.PyFields(arg);
        for (var i = 0; i < tokens.Length; i++)
        {
            var flag = tokens[i];
            var value = i + 1 < tokens.Length ? tokens[i + 1] : null;
            switch (flag)
            {
                case "--loop":
                    asked.Loop = true;
                    continue;
                case "--fps" when value is not null:
                    asked.Fps = Speed(flag, value);
                    break;
                case "--cols" when sized && value is not null:
                    asked.Cols = WholeNumber(flag, value, MaxCols);
                    break;
                case "--rows" when sized && value is not null:
                    asked.Rows = WholeNumber(flag, value, MaxRows);
                    break;
                case "--mode" when sized && value is not null:
                    asked.Mode = value is "truecolor" or "256" or "16"
                        ? value
                        : throw new ShellCommandException(
                            $"unknown mode {Screen.PyText.PyRepr(value)} (use truecolor, 256, or 16)");
                    break;
                default:
                    if (flag.StartsWith("--", StringComparison.Ordinal)) throw new ShellCommandException("unknown flag: " + flag);
                    asked.Url = flag;
                    continue;
            }

            i++;
        }

        return asked.Url.Length > 0 ? asked : throw new ShellCommandException(usage);
    }

    private static int WholeNumber(string flag, string value, int highest) =>
        Whole().IsMatch(value)
        && int.TryParse(value.TrimStart('0'), NumberStyles.None, CultureInfo.InvariantCulture, out var number)
        && number <= highest
            ? number
            : throw new ShellCommandException($"invalid {flag} value: {value}");

    private static double Speed(string flag, string value) =>
        Decimal().IsMatch(value)
        && double.Parse(value, NumberStyles.AllowDecimalPoint, CultureInfo.InvariantCulture) is > 0 and <= MaxFps and var speed
            ? speed
            : throw new ShellCommandException($"invalid {flag} value: {value}");

    /// <summary>Cut an asciicast v2 recording into frames of equal length, the first of which clears the screen.</summary>
    internal static List<string> Cut(byte[] recording, double fps)
    {
        // Only at a newline: a line separator may stand in an event's text.
        var lines = Encoding.UTF8.GetString(recording).Split('\n').Where(line => !string.IsNullOrWhiteSpace(line)).ToList();
        if (lines.Count == 0) throw new ShellCommandException("empty cast file");
        CheckHeader(lines[0]);
        var events = lines.Skip(1).Select(OutputEvent).OfType<(double At, string Text)>().ToList();
        if (events.Count == 0) throw new ShellCommandException("no output events in cast file");

        var duration = 1.0 / fps;
        var count = Math.Max(1, (int)Math.Min((events[^1].At + duration) / duration, MaxRecordingFrames + 1));
        if (count > MaxRecordingFrames)
        {
            throw new ShellCommandException($"cast file is too long (more than {MaxRecordingFrames} frames)");
        }

        var slices = new StringBuilder?[count];
        foreach (var (at, text) in events)
        {
            // An event out of order is played in the first or the last frame at the latest.
            (slices[(int)Math.Clamp(at / duration, 0, count - 1)] ??= new()).Append(text);
        }

        var first = Array.FindIndex(slices, slice => slice is { Length: > 0 });
        if (first < 0) throw new ShellCommandException("cast file has no displayable output");
        return [ShellOutput.ClearScreen, .. slices.Skip(first).Select(slice => slice?.ToString() ?? "")];
    }

    private static void CheckHeader(string line)
    {
        object? header;
        try
        {
            header = Json(line);
        }
        catch (JsonException ex)
        {
            throw new ShellCommandException("invalid cast header: " + ex.Message);
        }

        if (header is not Dictionary<string, object?> fields)
        {
            throw new ShellCommandException("invalid cast header: header is not an object");
        }

        var version = fields.GetValueOrDefault("version");
        if (version is not (2L or 2.0))
        {
            throw new ShellCommandException("unsupported asciicast version: " + PyValue.Text(version));
        }
    }

    /// <summary>The time and the text of a line that records output; null for any other.</summary>
    private static (double At, string Text)? OutputEvent(string line)
    {
        try
        {
            if (Json(line) is not List<object?> { Count: >= 3 } fields || fields[1] is not "o") return null;
            double? at = fields[0] switch
            {
                bool flag => flag ? 1 : 0,
                string text => double.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out var read) ? read : null,
                System.Text.Json.JsonElement number => number.GetDouble(), // past 64 bits
                IConvertible number => number.ToDouble(CultureInfo.InvariantCulture),
                _ => null,
            };
            return at is { } time && double.IsFinite(time) ? (time, PyValue.Text(fields[2])) : null;
        }
        catch (JsonException)
        {
            return null; // no event: skipped like any other line that is not output
        }
    }

    private static object? Json(string line)
    {
        using var read = JsonDocument.Parse(line);
        return ControlChannelCodec.JsonElementToObject(read.RootElement, halfCharacters: true);
    }

    [GeneratedRegex(@"^[0-9]+\z", RegexOptions.CultureInvariant)]
    private static partial Regex Whole();

    [GeneratedRegex(@"^([0-9]+(\.[0-9]*)?|\.[0-9]+)\z", RegexOptions.CultureInvariant)]
    private static partial Regex Decimal();
}
