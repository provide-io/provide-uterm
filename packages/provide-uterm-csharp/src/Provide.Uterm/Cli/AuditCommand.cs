//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

using Provide.Uterm.Audit;

namespace Provide.Uterm.Cli;

/// <summary><c>uterm audit</c>. Port of <c>cli/audit.py</c>.</summary>
internal static class AuditCommand
{
    internal static readonly Command Spec = new(
        "audit",
        "verify a tamper-evident WORM audit log",
        "Verify the integrity of a hash-chained append-only audit log.",
        [],
        Actions:
        [
            new(
                "verify",
                "verify the hash chain of an audit log file",
                "Walk the audit log and confirm no record was inserted, deleted, reordered, or altered.",
                [
                    new("PATH", "path to the JSONL audit log to verify"),
                    new("--expected-seq", "expected head sequence number (requires --expected-hash)", "N", Kind: ArgumentKind.Whole),
                    new("--expected-hash", "expected head record hash (requires --expected-seq)", "HEX"),
                ],
                VerifyAsync),
        ]);

    private static Task<int> VerifyAsync(Given given, TextWriter o, TextWriter e)
    {
        if (given.Has("--expected-seq") != given.Has("--expected-hash")) throw new UsageException("--expected-seq and --expected-hash must be given together");
        var head = given.Has("--expected-seq") ? new AuditChain.ExpectedHead { Seq = given.Whole("--expected-seq"), Hash = given.Needed("--expected-hash") } : null;
        var result = AuditChain.VerifyAuditLog(given.Needed("PATH"), head);
        o.WriteLine(result.Ok
            ? $"OK: {result.Count} records, head seq={result.HeadSeq?.ToString() ?? "None"} hash={result.HeadHash ?? "None"}"
            : $"TAMPERED: {result.Reason} at seq={result.FirstBadSeq?.ToString() ?? "None"}");
        return Task.FromResult(result.Ok ? 0 : 1);
    }
}
