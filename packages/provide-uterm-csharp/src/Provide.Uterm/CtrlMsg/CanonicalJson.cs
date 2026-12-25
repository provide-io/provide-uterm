//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.Text;
using System.Text.Json;

namespace Provide.Uterm.CtrlMsg;

/// <summary>
/// Serialises values exactly as CPython's
/// json.dumps(v, sort_keys=True, separators=(",", ":")).
/// Load-bearing for identity-frame HMAC signatures.
/// </summary>
public static class CanonicalJson
{
    /// <param name="v">The value to write.</param>
    /// <param name="ensureAscii">
    /// CPython's <c>ensure_ascii</c>. The identity frames are signed with it on;
    /// the audit chain is hashed with it off, so its text stays as it was written.
    /// </param>
    public static string Serialize(object? v, bool ensureAscii = true)
    {
        var b = new StringBuilder();
        Encode(b, v, ensureAscii);
        return b.ToString();
    }

    private static void Encode(StringBuilder b, object? v, bool ensureAscii)
    {
        switch (v)
        {
            case null:
                b.Append("null");
                break;
            case bool x:
                b.Append(x ? "true" : "false");
                break;
            case string s:
                EncodeString(b, s, ensureAscii);
                break;
            case byte or sbyte or short or ushort or int or uint:
                b.Append(Convert.ToInt64(v, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture));
                break;
            case long l:
                b.Append(l.ToString(CultureInfo.InvariantCulture));
                break;
            case ulong ul:
                b.Append(ul.ToString(CultureInfo.InvariantCulture));
                break;
            case float f:
                b.Append(PyFloatRepr(f));
                break;
            case double d:
                b.Append(PyFloatRepr(d));
                break;
            case decimal m:
                b.Append(PyFloatRepr((double)m));
                break;
            case JsonElement je:
                EncodeJsonElement(b, je, ensureAscii);
                break;
            case IReadOnlyDictionary<string, object?> map:
                EncodeMap(b, map, ensureAscii);
                break;
            case IDictionary<string, object?> map:
                EncodeMap(b, map, ensureAscii);
                break;
            case System.Collections.IDictionary dict:
            {
                var converted = new Dictionary<string, object?>();
                foreach (System.Collections.DictionaryEntry e in dict)
                {
                    converted[Convert.ToString(e.Key, CultureInfo.InvariantCulture)!] = e.Value;
                }

                EncodeMap(b, converted, ensureAscii);
                break;
            }
            case System.Collections.IEnumerable list when v is not string:
                EncodeList(b, list, ensureAscii);
                break;
            default:
                throw new ArgumentException($"ctrlmsg: cannot canonically encode value of type {v.GetType()}");
        }
    }

    private static void EncodeJsonElement(StringBuilder b, JsonElement je, bool ensureAscii)
    {
        switch (je.ValueKind)
        {
            case JsonValueKind.Null:
                b.Append("null");
                break;
            case JsonValueKind.True:
                b.Append("true");
                break;
            case JsonValueKind.False:
                b.Append("false");
                break;
            case JsonValueKind.String:
                EncodeString(b, je.GetString() ?? "", ensureAscii);
                break;
            case JsonValueKind.Number:
            {
                var raw = je.GetRawText();
                if (raw.IndexOfAny(['.', 'e', 'E']) >= 0)
                {
                    b.Append(PyFloatRepr(je.GetDouble()));
                }
                else
                {
                    // json.loads reads "-0" as the integer 0.
                    b.Append(raw == "-0" ? "0" : raw);
                }

                break;
            }
            case JsonValueKind.Object:
            {
                var keys = je.EnumerateObject().Select(p => p.Name).OrderBy(k => k, CodePointOrder).ToList();
                b.Append('{');
                for (var i = 0; i < keys.Count; i++)
                {
                    if (i > 0)
                    {
                        b.Append(',');
                    }

                    EncodeString(b, keys[i], ensureAscii);
                    b.Append(':');
                    EncodeJsonElement(b, je.GetProperty(keys[i]), ensureAscii);
                }

                b.Append('}');
                break;
            }
            case JsonValueKind.Array:
            {
                b.Append('[');
                var first = true;
                foreach (var item in je.EnumerateArray())
                {
                    if (!first)
                    {
                        b.Append(',');
                    }

                    first = false;
                    EncodeJsonElement(b, item, ensureAscii);
                }

                b.Append(']');
                break;
            }
            default:
                throw new ArgumentException($"ctrlmsg: cannot canonically encode JsonElement {je.ValueKind}");
        }
    }

    // sort_keys orders by code point. UTF-16 order differs: it puts a surrogate
    // (U+D800-DFFF, a code point past the BMP) before U+E000-FFFF.
    private static readonly Comparer<string> CodePointOrder = Comparer<string>.Create(static (x, y) =>
    {
        var at = x.AsSpan().CommonPrefixLength(y);
        return at == x.Length || at == y.Length
            ? x.Length.CompareTo(y.Length)
            : Rank(x[at]).CompareTo(Rank(y[at]));

        static int Rank(char c) => char.IsSurrogate(c) ? c + 0x10000 : c;
    });

    private static void EncodeMap(StringBuilder b, IEnumerable<KeyValuePair<string, object?>> map, bool ensureAscii)
    {
        var pairs = map.OrderBy(kv => kv.Key, CodePointOrder).ToList();
        b.Append('{');
        for (var i = 0; i < pairs.Count; i++)
        {
            if (i > 0)
            {
                b.Append(',');
            }

            EncodeString(b, pairs[i].Key, ensureAscii);
            b.Append(':');
            Encode(b, pairs[i].Value, ensureAscii);
        }

        b.Append('}');
    }

    private static void EncodeList(StringBuilder b, System.Collections.IEnumerable list, bool ensureAscii)
    {
        b.Append('[');
        var first = true;
        foreach (var e in list)
        {
            if (!first)
            {
                b.Append(',');
            }

            first = false;
            Encode(b, e, ensureAscii);
        }

        b.Append(']');
    }

    private static void EncodeString(StringBuilder b, string s, bool ensureAscii)
    {
        b.Append('"');
        foreach (var r in s)
        {
            switch (r)
            {
                case '"':
                    b.Append("\\\"");
                    break;
                case '\\':
                    b.Append("\\\\");
                    break;
                case '\n':
                    b.Append("\\n");
                    break;
                case '\r':
                    b.Append("\\r");
                    break;
                case '\t':
                    b.Append("\\t");
                    break;
                case '\b':
                    b.Append("\\b");
                    break;
                case '\f':
                    b.Append("\\f");
                    break;
                default:
                    if (r >= ' ' && (r <= '~' || !ensureAscii))
                    {
                        b.Append(r);
                    }
                    else
                    {
                        // Python escapes a code point past the BMP as its two
                        // surrogates, which is how UTF-16 already holds it.
                        b.Append(CultureInfo.InvariantCulture, $"\\u{(int)r:x4}");
                    }

                    break;
            }
        }

        b.Append('"');
    }

    /// <summary>
    /// Format f exactly as CPython's repr()/json.dumps would: shortest
    /// round-trip decimal with Python fixed/exponential thresholds.
    /// Mirrors packages/provide-uterm-go/ctrlmsg pyFloatRepr.
    /// </summary>
    public static string PyFloatRepr(double f)
    {
        if (double.IsNaN(f))
        {
            return "NaN";
        }

        if (double.IsPositiveInfinity(f))
        {
            return "Infinity";
        }

        if (double.IsNegativeInfinity(f))
        {
            return "-Infinity";
        }

        // Shortest round-trip scientific form (Go: strconv.FormatFloat(f, 'e', -1, 64)).
        var sci = FormatFloatScientificShortest(f);
        var neg = false;
        if (sci[0] == '-')
        {
            neg = true;
            sci = sci[1..];
        }

        var ePos = sci.IndexOf('e');
        var mantissa = sci[..ePos];
        var exp = int.Parse(sci[(ePos + 1)..], CultureInfo.InvariantCulture);
        var digits = mantissa.Replace(".", "", StringComparison.Ordinal);
        var ndigits = digits.Length;
        var decpt = exp + 1;

        string body;
        if (decpt <= -4 || decpt > 16)
        {
            body = FormatExponential(digits, decpt);
        }
        else
        {
            body = FormatFixed(digits, ndigits, decpt);
        }

        return neg ? "-" + body : body;
    }

    /// <summary>
    /// Shortest round-trip scientific form like Go's FormatFloat(f,'e',-1,64):
    /// e.g. "1.5e+00", "1e+16", "0e+00", "-0e+00".
    /// </summary>
    private static string FormatFloatScientificShortest(double f)
    {
        if (f == 0.0)
        {
            return double.IsNegative(f) ? "-0e+00" : "0e+00";
        }

        // "R" is round-trip; convert to scientific digits + exponent.
        var g = f.ToString("R", CultureInfo.InvariantCulture);
        // Handle if R already used E notation
        if (g.Contains('E', StringComparison.OrdinalIgnoreCase))
        {
            return NormalizeScientificFromR(g);
        }

        var neg = g.StartsWith('-');
        if (neg)
        {
            g = g[1..];
        }

        string digits;
        int exp;
        if (g.Contains('.'))
        {
            var dot = g.IndexOf('.');
            var intPart = g[..dot];
            var frac = g[(dot + 1)..];
            if (intPart == "0" || intPart.Length == 0)
            {
                // 0.00xyz
                var trimmed = frac.TrimStart('0');
                var lead = frac.Length - trimmed.Length;
                digits = trimmed.Length == 0 ? "0" : trimmed;
                exp = -lead - 1;
            }
            else
            {
                digits = (intPart + frac).TrimEnd('0');
                exp = intPart.Length - 1;
            }
        }
        else
        {
            // An integral "R" string: no leading zeros, and non-zero (0 returned above).
            digits = g;
            exp = digits.Length - 1;
        }

        // Shortest mantissa: drop trailing zeros (1e+16 is "1", not "1000...0").
        // A non-zero value always keeps at least one non-zero digit.
        digits = digits.TrimEnd('0');

        var mant = digits.Length == 1 ? digits : digits[0] + "." + digits[1..];
        var expStr = exp >= 0
            ? "+" + exp.ToString(CultureInfo.InvariantCulture).PadLeft(2, '0')
            : "-" + (-exp).ToString(CultureInfo.InvariantCulture).PadLeft(2, '0');

        // Same decimal digits and exponent as the round-trip "R" string, only
        // re-spelled, so this parses back to f exactly (pinned by
        // Coverage100CanonicalJsonTests over a large deterministic sample).
        return (neg ? "-" : "") + mant + "e" + expStr;
    }

    private static string NormalizeScientificFromR(string g)
    {
        // e.g. -1.5E+16 or 1E-05
        var neg = g.StartsWith('-');
        if (neg)
        {
            g = g[1..];
        }

        var parts = g.Split('E', 'e');
        var mant = parts[0];
        var exp = int.Parse(parts[1], CultureInfo.InvariantCulture);
        if (mant.Contains('.'))
        {
            mant = mant.TrimEnd('0').TrimEnd('.');
        }

        var expStr = exp >= 0
            ? "+" + exp.ToString(CultureInfo.InvariantCulture).PadLeft(2, '0')
            : "-" + (-exp).ToString(CultureInfo.InvariantCulture).PadLeft(2, '0');
        return (neg ? "-" : "") + mant + "e" + expStr;
    }

    private static string FormatFixed(string digits, int ndigits, int decpt)
    {
        if (decpt <= 0)
        {
            return "0." + new string('0', -decpt) + digits;
        }

        if (decpt >= ndigits)
        {
            return digits + new string('0', decpt - ndigits) + ".0";
        }

        return digits[..decpt] + "." + digits[decpt..];
    }

    private static string FormatExponential(string digits, int decpt)
    {
        var mant = digits.Length == 1 ? digits : digits[0] + "." + digits[1..];
        var exp = decpt - 1;
        var sign = exp < 0 ? "-" : "+";
        if (exp < 0)
        {
            exp = -exp;
        }

        var es = exp.ToString(CultureInfo.InvariantCulture);
        if (es.Length < 2)
        {
            es = "0" + es;
        }

        return mant + "e" + sign + es;
    }
}
