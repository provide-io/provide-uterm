//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using System.Text;
using System.Text.Json;
using Provide.Uterm.Audit;
using Provide.Uterm.Cli;
using Provide.Uterm.ControlChannel;
using Provide.Uterm.CtrlMsg;

namespace Provide.Uterm.Tests.Cli;

public class AuditChainTests
{
    // A copy of the TypeScript corpus gen_auditchain_golden.py records from Python.
    private static readonly JsonElement Golden =
        JsonDocument.Parse(File.ReadAllText(TestData.PathTo("auditchain_golden.json"))).RootElement;

    private static void AssertResult(JsonElement row, AuditChain.VerifyResult result) =>
        Assert.Equal(
            row.GetProperty("name").GetString() + CanonicalJson.Serialize(row.GetProperty("result"), ensureAscii: false),
            row.GetProperty("name").GetString() + CanonicalJson.Serialize(
                new Dictionary<string, object?>
                {
                    ["ok"] = result.Ok,
                    ["count"] = result.Count,
                    ["head_seq"] = result.HeadSeq,
                    ["head_hash"] = result.HeadHash,
                    ["first_bad_seq"] = result.FirstBadSeq,
                    ["reason"] = result.Reason,
                },
                ensureAscii: false));

    private static AuditChain.VerifyResult VerifyText(string text) => VerifyBytes(Encoding.UTF8.GetBytes(text));

    private static AuditChain.VerifyResult VerifyBytes(byte[] bytes)
    {
        var path = Path.GetTempFileName();
        try
        {
            File.WriteAllBytes(path, bytes);
            return AuditChain.VerifyAuditLog(path);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void Chains_get_the_reference_verdict()
    {
        var rows = Golden.GetProperty("verified").EnumerateArray().ToList();
        Assert.Equal(25, rows.Count);
        foreach (var row in rows)
        {
            var records = row.GetProperty("records").EnumerateArray()
                .Select(one => ControlChannelCodec.JsonElementToDictionary(one)).ToList();
            var expected = row.GetProperty("expected_head");
            var head = expected.ValueKind == JsonValueKind.Null
                ? null
                : new AuditChain.ExpectedHead { Seq = expected[0].GetInt64(), Hash = expected[1].GetString()! };
            AssertResult(row, AuditChain.VerifyRecords(records, head));
        }
    }

    [Fact]
    public void Log_texts_get_the_reference_verdict()
    {
        var rows = Golden.GetProperty("lines").EnumerateArray().ToList();
        Assert.Equal(14, rows.Count);
        foreach (var row in rows)
        {
            AssertResult(row, VerifyText(row.GetProperty("text").GetString()!));
        }
    }

    [Fact]
    public void Bytes_no_parser_can_read_get_the_reference_verdict()
    {
        Assert.Equal(AuditChain.MaxRecordDepth, Golden.GetProperty("max_record_depth").GetInt32());
        var rows = Golden.GetProperty("unreadable").EnumerateArray().ToList();
        Assert.Equal(16, rows.Count);
        foreach (var row in rows)
        {
            AssertResult(row, VerifyBytes(Convert.FromHexString(row.GetProperty("bytes_hex").GetString()!)));
        }
    }

    // Only the depth decides, not the parser: a repeated field is named first,
    // as deep as the parser is asked to look, and no depth overflows the stack.
    [Theory]
    [InlineData(200, "{\"a\":1,\"a\":2}", "duplicate field on line 1")]
    [InlineData(200, "1", "unparseable line 1")]
    [InlineData(200_000, "1", "unparseable line 1")]
    public void Nesting_past_the_limit_is_a_verdict(int depth, string inner, string reason)
    {
        var res = VerifyText(new string('[', depth) + inner + new string(']', depth) + "\n");
        Assert.Equal((false, reason), (res.Ok, res.Reason));
    }

    // Python's text reader keeps a byte order mark, and json refuses it.
    [Fact]
    public void A_byte_order_mark_is_not_skipped() =>
        Assert.Equal("unparseable line 1", VerifyText("\ufeff[]\n").Reason);

    // What json.loads reads but no record can be; the last is half a surrogate pair.
    [Theory]
    [InlineData("[]", "malformed record", null)]
    [InlineData("5", "malformed record", null)]
    [InlineData("\"\\ud800\"", "malformed record", null)]
    [InlineData("{\"a\":\"\\ud800\"}", "unparseable line 1", 1L)]
    public void A_line_that_is_no_record_fails(string line, string reason, long? firstBad)
    {
        var res = VerifyText(line + "\n");
        Assert.False(res.Ok);
        Assert.Equal((reason, firstBad), (res.Reason, res.FirstBadSeq));
    }

    [Fact]
    public void EmptyLog_Ok()
    {
        var path = Path.Combine(Path.GetTempPath(), "empty-audit-" + Guid.NewGuid().ToString("N") + ".jsonl");
        File.WriteAllText(path, "");
        try
        {
            var r = AuditChain.VerifyAuditLog(path);
            Assert.True(r.Ok);
            Assert.Equal(0, r.Count);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void MissingFile_NotFound()
    {
        var r = AuditChain.VerifyAuditLog(Path.Combine(Path.GetTempPath(), "nope-" + Guid.NewGuid().ToString("N")));
        Assert.False(r.Ok);
        Assert.Equal("audit log not found", r.Reason);
    }

    [Fact]
    public void MakeRecord_ChainVerifies()
    {
        var r1 = AuditChain.MakeRecord(1, AuditChain.GenesisHash);
        var r2 = AuditChain.MakeRecord(2, (string)r1["record_hash"]!);
        var res = AuditChain.VerifyRecords(new[] { r1, r2 });
        Assert.True(res.Ok, res.Reason);
        Assert.Equal(2, res.Count);
        Assert.Equal(2, res.HeadSeq);
    }

    // The decoder keeps an integer past 64 bits as its literal, not as a long.
    [Fact]
    public void Sequence_number_past_64_bits_is_a_malformed_record()
    {
        var path = Path.GetTempFileName();
        try
        {
            var keys = string.Join(",", AuditChain.MakeRecord(1, AuditChain.GenesisHash).Keys
                .Select(key => $"\"{key}\":{(key == "seq" ? "123456789012345678901234567890" : "\"\"")}"));
            File.WriteAllText(path, "{" + keys + "}\n");
            var res = AuditChain.VerifyAuditLog(path);
            Assert.False(res.Ok);
            Assert.Equal("malformed record", res.Reason);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void BrokenSequence_Detected()
    {
        var r1 = AuditChain.MakeRecord(1, AuditChain.GenesisHash);
        var r2 = AuditChain.MakeRecord(3, (string)r1["record_hash"]!); // skip 2
        var res = AuditChain.VerifyRecords(new[] { r1, r2 });
        Assert.False(res.Ok);
        Assert.Equal("non-contiguous sequence", res.Reason);
    }

    // A timestamp that lands exactly on a second is the one reading in a
    // thousand whose double is integral, and an integral double is the one
    // System.Text.Json writes with no fractional part at all: 1787355317 where
    // the canonical form is 1787355317.0. Read back, a number with no decimal
    // point is an integer, and hashing an integer where a float was hashed puts
    // the chain out by one record — a valid log reported TAMPERED, roughly one
    // run in five hundred, on nothing but what time it was.
    //
    // Pinned with a fixed ts so the case is exercised on every run rather than
    // waited for, and written the way the format requires so the round trip is
    // the one a real producer's log takes.
    [Fact]
    public void ChainWrittenAtAnExactSecondStillVerifies()
    {
        var path = Path.Combine(Path.GetTempPath(), "audit-exact-second-" + Guid.NewGuid().ToString("N") + ".jsonl");
        var r1 = AuditChain.MakeRecord(1, AuditChain.GenesisHash, ts: 1787355317.0, monoNs: 1);
        var r2 = AuditChain.MakeRecord(2, (string)r1["record_hash"]!, ts: 1787355318.0, monoNs: 2);
        File.WriteAllLines(path, [CanonicalJson.Serialize(r1), CanonicalJson.Serialize(r2)]);
        try
        {
            var res = AuditChain.VerifyAuditLog(path);
            Assert.True(res.Ok, res.Reason);
            Assert.Equal(2, res.Count);
        }
        finally
        {
            File.Delete(path);
        }
    }

    [Fact]
    public void HeadMismatch_Detected()
    {
        var r1 = AuditChain.MakeRecord(1, AuditChain.GenesisHash);
        var res = AuditChain.VerifyRecords(new[] { r1 }, new AuditChain.ExpectedHead { Seq = 1, Hash = "deadbeef" });
        Assert.False(res.Ok);
        Assert.Equal("head mismatch — log truncated or rolled back", res.Reason);
    }
}
