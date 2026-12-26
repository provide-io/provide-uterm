//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Redaction;

namespace Provide.Uterm.Hub;

/// <summary>
/// Redacts what frames and events carry of a terminal. Port of the reference's
/// <c>router_redaction</c>; nothing it is given is changed, a copy is returned.
/// </summary>
internal static class OutputRedaction
{
    private static readonly StreamRedactor ServerRules = new(RedactionDefaults.DefaultRules());

    /// <summary>
    /// The event for somebody who only watches the session: without who did it, or null if
    /// it is not for him. What waits for somebody's decision, and what became of it, is for
    /// the people of the session, as the frames that say so are.
    /// </summary>
    public static Dictionary<string, object?>? WithoutPeople(Dictionary<string, object?> evt)
    {
        if (evt["type"] is "terminal.fanout.hold" or "approval_resolved") return null;
        var data = (Dictionary<string, object?>)evt["data"]!;
        return new(evt) { ["data"] = data.Where(field => field.Key is not ("owner" or "principal" or "tenant_id")).ToDictionary() };
    }

    public static string WithoutSecrets(string text) => ServerRules.Redact(text);

    /// <summary>Whether events of this type carry what the terminal showed, or somebody's words about it.</summary>
    public static bool IsContent(string? type) => type is "term" or "snapshot" or "analysis" or "annotation";

    /// <summary>
    /// The data of an event as it is stored: redacted by the server's own rules,
    /// which are for every reader. An annotation is redacted as a recording is, by
    /// the names of its fields too.
    /// </summary>
    public static Dictionary<string, object?> Stored(string type, Dictionary<string, object?> data) => type switch
    {
        "annotation" => (Dictionary<string, object?>)RedactionStructure.Redact(data, ServerRules.Redact, keyAware: true)!,
        "term" when data.GetValueOrDefault("data") is not string => new(data),
        _ => Data(type, data, ServerRules),
    };

    /// <summary>A copy of an event with its content redacted.</summary>
    public static Dictionary<string, object?> Event(Dictionary<string, object?> evt, StreamRedactor redactor) =>
        evt["type"] is string type && IsContent(type) && evt["data"] is Dictionary<string, object?> data
            ? new(evt) { ["data"] = Data(type, data, redactor) }
            : evt;

    /// <summary>A copy of a frame, or of the data of an event, with its content redacted.</summary>
    public static Dictionary<string, object?> Data(string type, Dictionary<string, object?> data, StreamRedactor redactor)
    {
        if (type == "annotation")
        {
            return (Dictionary<string, object?>)RedactionStructure.Redact(data, redactor.Redact)!;
        }

        var shown = new Dictionary<string, object?>(data);
        foreach (var field in FieldsOf(type).Where(data.ContainsKey))
        {
            shown[field] = RedactionStructure.Redact(data[field], redactor.Redact);
        }

        return shown;
    }

    /// <summary>The fields of a frame that carry content; the others are the protocol's own.</summary>
    private static string[] FieldsOf(string type) => type switch
    {
        "term" => ["data"],
        "snapshot" => ["screen", "raw_tail", "prompt_detected"],
        "analysis" => ["formatted", "raw"],
        _ => [],
    };
}
