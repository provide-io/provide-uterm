//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.RegularExpressions;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.Hub;
using Provide.Uterm.Recording;
using Provide.Uterm.Redaction;
using Provide.Uterm.Screen;

namespace Provide.Uterm.Server;

/// <summary>
/// What a hosted session's recording holds: each screen its connector sent
/// ("read"), what was typed ("send"), what its rules found in either
/// ("annotation") and, in <c>wire</c> mode, the traffic itself. Python's
/// <c>HostedSessionRuntime</c> with its <c>SessionLogger</c>.
/// </summary>
/// <remarks>
/// Entries are made first and written later, so that they can be made inside the caller's
/// lock, where the order of what is typed is known. What was typed while the last screen
/// ended at a password prompt is recorded by its length.
/// </remarks>
internal sealed partial class SessionRecorder(
    string sessionId, IClock clock, Func<bool> recording, bool wire, Redactor? redactor, SessionAnnotator annotator,
    Func<IReadOnlyList<Event>, Task> write)
{
    private const string Masked = "***";
    private volatile bool _atPasswordPrompt;

    /// <summary>The session runs.</summary>
    public void Started(List<Event> entries)
    {
        if (recording()) entries.Add(Entry("runtime_started", Payload(new() { ["session_id"] = sessionId })));
    }

    /// <summary>What ended a connection of the session, which goes on.</summary>
    public void Failed(string error, List<Event> entries)
    {
        if (recording()) entries.Add(Entry("runtime_error", Payload(new() { ["error"] = error })));
    }

    /// <summary>Something came for the connector, as it was sent.</summary>
    public void Received(string payload, List<Event> entries)
    {
        if (wire && recording()) entries.Add(Wire("wire_recv", payload));
    }

    /// <summary>Part of it was typed.</summary>
    public void Typed(string data, List<Event> entries)
    {
        if (!recording()) return;
        entries.Add(Entry("send", _atPasswordPrompt
            ? new()
            {
                ["keys"] = Masked,
                ["bytes_b64"] = Convert.ToBase64String(Encoding.ASCII.GetBytes(Masked)),
                ["masked"] = true,
                ["byte_count"] = Cp437.Encode(data).Length,
            }
            : Keys(Redacted(data))));
        Annotate(annotator.ScanInput(data), entries);
    }

    /// <summary>Part of it was a control message.</summary>
    public void Commanded(Dictionary<string, object?> message, List<Event> entries)
    {
        if (wire && recording()) entries.Add(Control("control_recv", message));
    }

    /// <summary>The connector sent a frame.</summary>
    public void Sent(string type, Dictionary<string, object?> frame, List<Event> entries)
    {
        var screen = type == "snapshot" ? frame.GetValueOrDefault("screen") as string ?? "" : null;
        // Seen whether it is recorded or not: a recording may begin at the prompt.
        if (screen is not null) _atPasswordPrompt = AsksForPassword(ScreenNormalize.StripAnsi(screen));
        if (!recording()) return;

        var data = type == "term" ? frame.GetValueOrDefault("data") as string ?? "" : null;
        if (wire)
        {
            entries.Add(Wire("wire_send", data is null
                ? ControlChannelCodec.EncodeControlFrame(frame)
                : ControlChannelCodec.EncodeTerminalData(data)));
            if (data is null && screen is null) entries.Add(Control("control_send", frame));
        }

        if (screen is not null)
        {
            var raw = Redacted(Cp437.Decode(Cp437.Encode(screen)));
            var read = Payload(frame);
            read["raw"] = raw;
            read["raw_bytes_b64"] = Convert.ToBase64String(Cp437.Encode(raw));
            entries.Add(Entry("read", read));
            Annotate(annotator.ScanSnapshot(frame), entries);
        }
        else if (data is not null)
        {
            Annotate(annotator.ScanOutput(data), entries);
        }
    }

    /// <summary>Write what was made, once the lock it was made in is released.</summary>
    public Task WriteAsync(List<Event> entries) => entries.Count == 0 ? Task.CompletedTask : write(entries);

    private void Annotate(IReadOnlyList<Annotation.Annotation> found, List<Event> entries) =>
        entries.AddRange(found.Select(annotation => Entry("annotation", Payload(annotation.ToDict()))));

    private static Dictionary<string, object?> Keys(string keys) => new()
    {
        ["keys"] = keys,
        ["bytes_b64"] = Convert.ToBase64String(Cp437.Encode(keys)),
    };

    private Event Wire(string name, string sent)
    {
        var text = Redacted(sent);
        return Entry(name, new() { ["text"] = text, ["bytes_b64"] = Convert.ToBase64String(Encoding.UTF8.GetBytes(text)) });
    }

    private Event Control(string name, Dictionary<string, object?> message) =>
        Entry(name, new() { ["control"] = Payload(message) });

    private Event Entry(string name, Dictionary<string, object?> data) => RecordingEntry(clock, sessionId, name, data);

    private string Redacted(string text) => redactor is null ? text : redactor(text);

    private Dictionary<string, object?> Payload(Dictionary<string, object?> data) => RecordingPayload(data, redactor);

    /// <summary>One entry of a session's recording.</summary>
    internal static Event RecordingEntry(IClock clock, string sessionId, string name, Dictionary<string, object?> data) => new()
    {
        ["ts"] = clock.Wall(),
        ["event"] = name,
        ["data"] = data,
        ["session_id"] = sessionId,
    };

    /// <summary>What a recording may hold of <paramref name="data"/>: a copy, and with a redactor one without its secrets.</summary>
    internal static Dictionary<string, object?> RecordingPayload(Dictionary<string, object?> data, Redactor? redactor) =>
        (Dictionary<string, object?>)RedactionStructure.Redact(data, redactor ?? (text => text), keyAware: redactor is not null)!;

    /// <summary>Whether <paramref name="screen"/>, without its escape sequences, ends with a prompt for a password.</summary>
    internal static bool AsksForPassword(string screen)
    {
        var end = screen.Length;
        while (end > 0 && (char.IsWhiteSpace(screen[end - 1]) || screen[end - 1] is >= '\x1c' and <= '\x1f')) end--;
        var lastLine = screen.AsSpan(0, end);
        lastLine = lastLine[(lastLine.LastIndexOf('\n') + 1)..];
        return lastLine is [.., ':'] && Password().IsMatch(lastLine);
    }

    // The long s counts as an s, as in the reference.
    [GeneratedRegex(@"pa[s\u017f][s\u017f](?:word|phra[s\u017f]e)", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant)]
    private static partial Regex Password();
}
