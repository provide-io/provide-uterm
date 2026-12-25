//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text.Json;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.DeckMux;

/// <summary>
/// Checks the untrusted values a browser ships in a presence update and puts
/// them in the form they are stored and re-broadcast in.
/// </summary>
/// <remarks>
/// The caps bound a memory-amplification surface, since each value goes to every
/// viewer. Python checks only selection and pin. Like the Go port, this holds
/// every field to the same size, and refuses a scroll_range that is not iterable:
/// Python stores one and then raises whenever it serializes that user.
/// </remarks>
internal static class PresenceValue
{
    private const int MaxBytes = 2048;
    private const int MaxKeys = 16;

    /// <summary>
    /// Whether <paramref name="value"/> may be stored in <paramref name="field"/>,
    /// and the value to store.
    /// </summary>
    internal static bool TryAccept(string field, object? value, out object? stored)
    {
        stored = null;
        try
        {
            var wire = ToWire(value);
            if (JsonDumpsLength(wire) > MaxBytes)
            {
                return false;
            }

            switch (field)
            {
                case "selection" or "pin":
                    stored = wire;
                    return wire is null or Dictionary<string, object?> { Count: <= MaxKeys };
                case "scroll_range":
                    stored = PythonList(wire);
                    return stored is not null;
                default:
                    stored = wire;
                    return true;
            }
        }
        catch (ArgumentException)
        {
            return false; // not a value JSON can carry
        }
    }

    // A copy of value that encodes to the JSON it was decoded from: a float keeps
    // its ".0", as in Python, where a CLR double would be written as an integer.
    private static object? ToWire(object? value) =>
        value is JsonElement je ? CopyToWire(ControlChannelCodec.JsonElementToObject(je)) : CopyToWire(value);

    private static object? CopyToWire(object? value) =>
        value switch
        {
            string => value,
            double d => JsonElement.Parse(FloatLiteral(d)),
            IEnumerable<KeyValuePair<string, object?>> map => map.ToDictionary(kv => kv.Key, kv => ToWire(kv.Value)),
            System.Collections.IEnumerable list => list.Cast<object?>().Select(ToWire).ToList(),
            _ => value,
        };

    // Only a literal past the double range decodes to an infinity. Python would
    // broadcast it as Infinity, which is not JSON, so send such a literal on.
    private static string FloatLiteral(double d) =>
        d switch
        {
            double.PositiveInfinity => "1e999",
            double.NegativeInfinity => "-1e999",
            double.NaN => throw new ArgumentException("NaN has no JSON literal"),
            _ => CanonicalJson.PyFloatRepr(d),
        };

    // len(json.dumps(value)): the canonical text plus the space that Python's
    // default separators put after each "," and ":".
    private static int JsonDumpsLength(object? wire) =>
        CanonicalJson.Serialize(wire).Length + CountSeparators(wire);

    private static int CountSeparators(object? wire) =>
        wire switch
        {
            Dictionary<string, object?> map => Math.Max(0, 2 * map.Count - 1) + map.Values.Sum(CountSeparators),
            List<object?> list => Math.Max(0, list.Count - 1) + list.Sum(CountSeparators),
            _ => 0,
        };

    // list(value), which Python's to_dict applies to scroll_range: a string gives
    // its characters and a dict its keys. Null when the value is not iterable.
    private static List<object?>? PythonList(object? wire) =>
        wire switch
        {
            string s => s.EnumerateRunes().Select(object? (rune) => rune.ToString()).ToList(),
            Dictionary<string, object?> map => map.Keys.ToList<object?>(),
            List<object?> list => list,
            _ => null,
        };
}
