//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Globalization;
using System.IO.Compression;
using System.Text;

namespace Provide.Uterm.TunnelClient;

/// <summary>What is shown of requests and answers. Port of <c>tunnel/http_proxy.py</c>.</summary>
internal static class HttpTraffic
{
    /// <summary>The longest body that is shown.</summary>
    internal const int BodyMaxBytes = 256 * 1024;

    /// <summary>The most encodings that are undone on one body.</summary>
    private const int MostEncodings = 4;

    /// <summary>What nobody would read as text: of such a body the size is told, and that is all.</summary>
    internal static readonly string[] BinaryTypes =
    [
        "application/gzip", "application/octet-stream", "application/pdf", "application/wasm", "application/zip", "audio/", "font/", "image/", "video/",
    ];

    /// <summary>
    /// Headers about one connection, which end with it (RFC 9110, section 7.6.1), and the
    /// credentials for a proxy.
    /// </summary>
    private static readonly HashSet<string> HopByHop = new(StringComparer.OrdinalIgnoreCase)
    {
        "connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "proxy-connection", "te", "trailer", "transfer-encoding", "upgrade",
    };

    /// <summary>A body as an event has it: its size always, itself if somebody can read it.</summary>
    internal static void AddBody(IDictionary<string, object?> to, byte[] body, string contentType)
    {
        to["body_size"] = body.Length;
        if (body.Length == 0) return;
        var type = contentType.Split(';')[0].Trim();
        if (BinaryTypes.Any(one => type.StartsWith(one, StringComparison.OrdinalIgnoreCase))) to["body_binary"] = true;
        else if (body.Length > BodyMaxBytes) to["body_truncated"] = true;
        else to["body_b64"] = Convert.ToBase64String(body);
    }

    /// <summary>The headers without those that are about one connection alone.</summary>
    internal static List<(string Name, string Value)> PassedOn(IReadOnlyCollection<(string Name, string Value)> headers)
    {
        var named = headers.Where(one => one.Name.Equals("connection", StringComparison.OrdinalIgnoreCase))
            .SelectMany(one => one.Value.Split(',', StringSplitOptions.TrimEntries)).ToHashSet(StringComparer.OrdinalIgnoreCase);
        return headers.Where(one => !HopByHop.Contains(one.Name) && !named.Contains(one.Name)).ToList();
    }

    /// <summary>A body without its encodings; null if it is not what they say, or grows too long.</summary>
    internal static byte[]? Decoded(byte[] body, string encoding, int most)
    {
        var names = encoding.ToLowerInvariant().Split(',', StringSplitOptions.TrimEntries | StringSplitOptions.RemoveEmptyEntries).Where(one => one != "identity").ToList();
        if (body.Length == 0) return body;
        if (names.Count > MostEncodings) return null;
        // The last one named was the last applied.
        names.Reverse();
        try
        {
            foreach (var name in names)
            {
                // "deflate" is meant to be zlib, and sent bare by enough servers.
                var isZlib = body is [var first, var second, ..] && (first & 0x0f) == 8 && ((first << 8) | second) % 31 == 0;
                using var packed = new MemoryStream(body);
                using Stream? plain = name switch
                {
                    "gzip" or "x-gzip" => new GZipStream(packed, CompressionMode.Decompress),
                    "br" => new BrotliStream(packed, CompressionMode.Decompress),
                    "deflate" when isZlib => new ZLibStream(packed, CompressionMode.Decompress),
                    "deflate" => new DeflateStream(packed, CompressionMode.Decompress),
                    _ => null,
                };
                if (plain is null) return null;
                using var held = new MemoryStream();
                var buffer = new byte[64 * 1024];
                while (plain.Read(buffer) is var count and > 0)
                {
                    if (held.Length + count > most) return null;
                    held.Write(buffer, 0, count);
                }

                body = held.ToArray();
            }

            return body;
        }
        catch (Exception error) when (error is InvalidDataException or IOException)
        {
            return null;
        }
    }

    /// <summary>
    /// One line about a request, or about its answer if there is a <paramref name="status"/>. It
    /// is written to terminals, so whatever is not printable ASCII is percent-encoded.
    /// </summary>
    internal static string LogLine(string method, string url, int? status, double? durationMs, int bodySize)
    {
        var request = $"{Printable(method)} {Printable(url)}";
        if (status is null) return $"\u2192 {request} ({HumanSize(bodySize)})";
        var took = durationMs is { } ms ? Math.Round(ms, MidpointRounding.ToEven).ToString("F0", CultureInfo.InvariantCulture) + "ms" : "?";
        return $"\u2190 {status} {request} ({took}, {HumanSize(bodySize)}){(status >= 500 ? " \u26a0" : "")}";
    }

    private static string Printable(string text) =>
        string.Concat(Encoding.UTF8.GetBytes(text).Select(one => one is >= 0x20 and <= 0x7e ? ((char)one).ToString() : $"%{one:X2}"));

    internal static string HumanSize(double bytes) => bytes switch
    {
        < 1024 => string.Create(CultureInfo.InvariantCulture, $"{bytes}B"),
        < 1024 * 1024 => Tenths(bytes / 1024.0) + "KB",
        _ => Tenths(bytes / (1024.0 * 1024)) + "MB",
    };

    private static string Tenths(double value) => Math.Round(value, 1, MidpointRounding.ToEven).ToString("F1", CultureInfo.InvariantCulture);
}
