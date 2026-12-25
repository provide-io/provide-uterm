//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Cli;

/// <summary>
/// Tamper-evident WORM audit hash-chain verifier.
/// Port of packages/provide-uterm-go/cli/auditchain.go.
/// </summary>
public static class AuditChain
{
    public const string GenesisHash = "0000000000000000000000000000000000000000000000000000000000000000";

    private static readonly string[] PayloadKeys =
    [
        "seq", "ts", "mono_ns", "action", "principal",
        "session_id", "source_ip", "detail", "prev_hash",
    ];

    private static readonly string[] RecordKeys =
    [
        "seq", "ts", "mono_ns", "action", "principal",
        "session_id", "source_ip", "detail", "prev_hash", "record_hash",
    ];

    private static readonly UTF8Encoding StrictUtf8 = new(false, throwOnInvalidBytes: true);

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
    /// not JSON is reported as <c>unparseable line N</c> (1-based), and an object
    /// naming a field twice, at any depth, as <c>duplicate field on line N</c>.
    /// </summary>
    public static VerifyResult VerifyAuditLog(string path, ExpectedHead? head = null)
    {
        if (!File.Exists(path))
        {
            return new VerifyResult { Reason = "audit log not found" };
        }

        var records = new List<Dictionary<string, object?>?>();
        var lineNo = 0;
        foreach (var line in File.ReadLines(path))
        {
            lineNo++;
            if (string.IsNullOrWhiteSpace(line))
            {
                continue;
            }

            try
            {
                using var doc = JsonDocument.Parse(line);
                if (NamesAFieldTwice(doc.RootElement))
                {
                    return Bad($"duplicate field on line {lineNo}", records.Count, lineNo);
                }

                records.Add(doc.RootElement.ValueKind == JsonValueKind.Object
                    ? ControlChannel.ControlChannelCodec.JsonElementToDictionary(doc.RootElement)
                    : null);
            }
            catch (Exception ex) when (ex is JsonException or InvalidOperationException)
            {
                // InvalidOperationException: a string escaping half a surrogate pair,
                // which parses and only fails when it is read.
                return Bad($"unparseable line {lineNo}", records.Count, lineNo);
            }
        }

        return VerifyRecords(records, head);
    }

    /// <summary>
    /// Verify that records form an unbroken hash chain. The first one sets the
    /// starting sequence number. A null entry is a log line that held JSON but
    /// not an object.
    /// </summary>
    public static VerifyResult VerifyRecords(IReadOnlyList<Dictionary<string, object?>?> records, ExpectedHead? head = null)
    {
        var prevHash = GenesisHash;
        long? lastSeq = null;
        string? lastHash = null;
        var count = 0;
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
        }

        var ok = head is null || (head.Seq == lastSeq && head.Hash == lastHash);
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
        string sessionId = "",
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
            ["session_id"] = sessionId,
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
        return el.EnumerateObject().Any(p => !seen.Add(p.Name) || NamesAFieldTwice(p.Value));
    }

    /// <summary>The record's sequence number; null when absent or not a 64-bit integer.</summary>
    private static long? SeqOf(Dictionary<string, object?> rec) =>
        rec.GetValueOrDefault("seq") switch
        {
            long l => l,
            int i => i,
            _ => null,
        };
}
