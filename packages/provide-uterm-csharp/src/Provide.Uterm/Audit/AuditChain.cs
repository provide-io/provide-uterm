//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Audit;

/// <summary>
/// What a record of the tamper-evident WORM audit log is, and whether a log of
/// them is whole. <see cref="AuditChainFile"/> writes one. Python's
/// <c>server/audit_chain.py</c>; see docs/worm-audit.md.
/// </summary>
public static class AuditChain
{
    public const string GenesisHash = "0000000000000000000000000000000000000000000000000000000000000000";

    /// <summary>How deep a line of the log may nest, the record itself being 1.</summary>
    public const int MaxRecordDepth = 64;

    private static readonly string[] PayloadKeys =
    [
        "seq", "ts", "mono_ns", "action", "principal", "tenant_id",
        "session_id", "session_tenant_id", "source_ip", "detail", "prev_hash",
    ];

    internal static readonly string[] RecordKeys =
    [
        "seq", "ts", "mono_ns", "action", "principal", "tenant_id",
        "session_id", "session_tenant_id", "source_ip", "detail", "prev_hash", "record_hash",
    ];

    private static readonly UTF8Encoding StrictUtf8 = new(false, throwOnInvalidBytes: true);

    // Deeper than a record may nest, so that the verdict is ours and not the parser's.
    private static readonly JsonDocumentOptions ParserOptions = new() { MaxDepth = 1000 };

    public sealed class VerifyResult
    {
        public bool Ok { get; init; }
        public int Count { get; init; }
        public long? HeadSeq { get; init; }
        public string? HeadHash { get; init; }
        public long? FirstBadSeq { get; init; }
        public string? Reason { get; init; }
    }

    public sealed class ExpectedHead
    {
        public long Seq { get; init; }
        public string Hash { get; init; } = "";
    }

    public static string ComputeRecordHash(ReadOnlySpan<byte> payload)
    {
        var sum = SHA256.HashData(payload);
        return Convert.ToHexString(sum).ToLowerInvariant();
    }

    /// <summary>
    /// The bytes a record's hash covers — every field except the hash itself, as CPython's
    /// json.dumps(subset, sort_keys=True, separators=(',',':'), ensure_ascii=False) writes them.
    /// </summary>
    public static byte[] CanonicalPayload(IReadOnlyDictionary<string, object?> record) =>
        StrictUtf8.GetBytes(CanonicalJson.Serialize(PayloadKeys.ToDictionary(k => k, k => record[k]), ensureAscii: false));

    /// <summary>
    /// Verify an on-disk JSONL audit log. Blank lines are skipped. A line that is
    /// not UTF-8, not JSON, holds a lone surrogate or a number that is not finite,
    /// or nests deeper than <see cref="MaxRecordDepth"/> is reported as <c>unparseable line N</c>
    /// (1-based), and an object naming a field twice, at any depth, as
    /// <c>duplicate field on line N</c>.
    /// </summary>
    /// <param name="path">The log.</param>
    /// <param name="head">What its last record has to be.</param>
    /// <param name="checkpoint">
    /// A head the log had once: some record has to be it, and more may follow, as
    /// after a crash that came before the next checkpoint.
    /// </param>
    public static VerifyResult VerifyAuditLog(string path, ExpectedHead? head = null, ExpectedHead? checkpoint = null)
    {
        if (!File.Exists(path))
        {
            return new VerifyResult { Reason = "audit log not found" };
        }

        using var log = File.OpenRead(path);
        return VerifyLines(log, head, checkpoint);
    }

    internal static VerifyResult VerifyLines(Stream log, ExpectedHead? head = null, ExpectedHead? checkpoint = null)
    {
        var records = new List<Dictionary<string, object?>?>();
        var lineNo = 0;

        // Latin-1 gives each byte its own character, so the lines are split
        // before anything is decoded and one bad byte costs one line.
        using var reader = new StreamReader(log, Encoding.Latin1, detectEncodingFromByteOrderMarks: false);
        while (reader.ReadLine() is { } bytes)
        {
            lineNo++;
            try
            {
                var line = StrictUtf8.GetString(Encoding.Latin1.GetBytes(bytes)).Trim();
                if (line.Length == 0)
                {
                    continue;
                }

                records.Add(ParseLine(line));
            }
            catch (DuplicateFieldException)
            {
                return Bad($"duplicate field on line {lineNo}", records.Count, lineNo);
            }
            catch (Exception ex) when (ex is JsonException or InvalidOperationException or DecoderFallbackException)
            {
                // InvalidOperationException: a string escaping half a surrogate pair,
                // which parses and only fails when it is read.
                return Bad($"unparseable line {lineNo}", records.Count, lineNo);
            }
        }

        return VerifyRecords(records, head, checkpoint);
    }

    /// <summary>One line as a record; null if it is JSON but not an object, and throws if it is no line at all.</summary>
    internal static Dictionary<string, object?>? ParseLine(string line)
    {
        using var doc = JsonDocument.Parse(line, ParserOptions);
        if (NamesAFieldTwice(doc.RootElement)) throw new DuplicateFieldException();
        if (NestsDeeperThan(doc.RootElement, MaxRecordDepth)) throw new JsonException("nested too deep");
        if (HoldsNoNumber(doc.RootElement)) throw new JsonException("a number that is not finite");
        return doc.RootElement.ValueKind == JsonValueKind.Object
            ? ControlChannel.ControlChannelCodec.JsonElementToDictionary(doc.RootElement)
            : null;
    }

    /// <summary>A JSON object names one field twice.</summary>
    internal sealed class DuplicateFieldException : FormatException;

    /// <summary>
    /// Verify that records form an unbroken hash chain. The first one sets the
    /// starting sequence number. A null entry is a log line that held JSON but
    /// not an object.
    /// </summary>
    public static VerifyResult VerifyRecords(
        IReadOnlyList<Dictionary<string, object?>?> records, ExpectedHead? head = null, ExpectedHead? checkpoint = null)
    {
        var prevHash = GenesisHash;
        long? lastSeq = null;
        string? lastHash = null;
        var count = 0;
        var checkpointMissing = checkpoint is not null;
        foreach (var rec in records)
        {
            count++;

            // The hash covers the known fields alone, so any other field could be
            // written into a sealed record without breaking the chain.
            if (rec is null || rec.Count != RecordKeys.Length || !RecordKeys.All(rec.ContainsKey)
                || SeqOf(rec) is not { } seq)
            {
                return Bad("malformed record", count, rec is null ? null : SeqOf(rec));
            }

            if (lastSeq is not null && seq != lastSeq + 1)
            {
                return Bad("non-contiguous sequence", count, seq);
            }

            if (rec["prev_hash"] as string != prevHash)
            {
                return Bad("broken hash link", count, seq);
            }

            string computed;
            try
            {
                computed = ComputeRecordHash(CanonicalPayload(rec));
            }
            catch (ArgumentException)
            {
                return Bad("malformed record", count, seq);
            }

            if (rec["record_hash"] as string != computed)
            {
                return Bad("record hash mismatch — content altered", count, seq);
            }

            prevHash = computed;
            lastSeq = seq;
            lastHash = computed;
            if (checkpoint is not null && checkpoint.Seq == seq && checkpoint.Hash == computed) checkpointMissing = false;
        }

        var ok = !checkpointMissing && (head is null || (head.Seq == lastSeq && head.Hash == lastHash));
        return new VerifyResult
        {
            Ok = ok,
            Count = count,
            HeadSeq = lastSeq,
            HeadHash = lastHash,
            FirstBadSeq = ok ? null : lastSeq,
            Reason = ok ? null : "head mismatch — log truncated or rolled back",
        };
    }

    /// <summary>Append a well-formed record (for tests / local writers).</summary>
    public static Dictionary<string, object?> MakeRecord(
        long seq,
        string prevHash,
        string action = "event",
        string principal = "system",
        string? tenantId = null,
        string sessionId = "",
        string? sessionTenantId = null,
        string sourceIp = "",
        object? detail = null,
        double? ts = null,
        long? monoNs = null)
    {
        var rec = new Dictionary<string, object?>
        {
            ["seq"] = seq,
            ["ts"] = ts ?? DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() / 1000.0,
            ["mono_ns"] = monoNs ?? DateTime.UtcNow.Ticks,
            ["action"] = action,
            ["principal"] = principal,
            ["tenant_id"] = tenantId,
            ["session_id"] = sessionId,
            ["session_tenant_id"] = sessionTenantId,
            ["source_ip"] = sourceIp,
            ["detail"] = detail ?? new Dictionary<string, object?>(),
            ["prev_hash"] = prevHash,
        };
        rec["record_hash"] = ComputeRecordHash(CanonicalPayload(rec));
        return rec;
    }

    private static VerifyResult Bad(string reason, int count, long? seq) =>
        new() { Reason = reason, Count = count, FirstBadSeq = seq };

    /// <summary>
    /// Whether an object, at any depth, names a field twice. A reader keeps one of
    /// the two, so the hash would verify while the line still shows the other.
    /// </summary>
    private static bool NamesAFieldTwice(JsonElement el)
    {
        if (el.ValueKind == JsonValueKind.Array)
        {
            return el.EnumerateArray().Any(NamesAFieldTwice);
        }

        if (el.ValueKind != JsonValueKind.Object)
        {
            return false;
        }

        var seen = new HashSet<string>(StringComparer.Ordinal);
        return el.EnumerateObject().Any(p => !seen.Add(NameOf(p)) || NamesAFieldTwice(p.Value));
    }

    /// <summary>The field's name; as it was written when it escapes half a surrogate pair.</summary>
    private static string NameOf(JsonProperty property)
    {
        try
        {
            return property.Name;
        }
        catch (InvalidOperationException)
        {
            return Encoding.UTF8.GetString(JsonMarshal.GetRawUtf8PropertyName(property));
        }
    }

    private static bool NestsDeeperThan(JsonElement el, int depth) => el.ValueKind switch
    {
        JsonValueKind.Object => depth == 0 || el.EnumerateObject().Any(p => NestsDeeperThan(p.Value, depth - 1)),
        JsonValueKind.Array => depth == 0 || el.EnumerateArray().Any(item => NestsDeeperThan(item, depth - 1)),
        _ => false,
    };

    /// <summary>Whether a number in it is none: one as large as <c>1e999</c> is written like any other and is infinity.</summary>
    private static bool HoldsNoNumber(JsonElement el) => el.ValueKind switch
    {
        JsonValueKind.Object => el.EnumerateObject().Any(p => HoldsNoNumber(p.Value)),
        JsonValueKind.Array => el.EnumerateArray().Any(HoldsNoNumber),
        // An integer has all its digits here, however many.
        JsonValueKind.Number => el.GetRawText().AsSpan().IndexOfAny(".eE") >= 0 && !double.IsFinite(el.GetDouble()),
        _ => false,
    };

    /// <summary>The record's sequence number; null when absent or not a 64-bit integer.</summary>
    private static long? SeqOf(Dictionary<string, object?> rec) =>
        rec.GetValueOrDefault("seq") switch
        {
            long l => l,
            int i => i,
            _ => null,
        };
}
