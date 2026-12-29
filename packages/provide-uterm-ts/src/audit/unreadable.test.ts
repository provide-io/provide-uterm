//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is said of a log that cannot be read: a verdict, never an error. */

import { describe, expect, it } from "vitest";
import { asPyFloat } from "../pycompat/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  type AuditRecord,
  canonicalPayload,
  computeRecordHash,
  MAX_RECORD_DEPTH,
  verifyAuditLog,
  verifyRecords,
} from "./index.ts";

const golden = loadGolden<{
  chain: AuditRecord[];
  max_record_depth: number;
  unreadable: { name: string; bytes_hex: string; result: Record<string, unknown> }[];
}>("auditchain_golden.json");

const record = golden.chain[0] as AuditRecord;
const line = JSON.stringify(record);

describe("a log that cannot be read", () => {
  it("replays every row", () => expect(golden.unreadable).toHaveLength(16));

  it("nests as deep as the reference lets it", () => expect(MAX_RECORD_DEPTH).toBe(golden.max_record_depth));

  it.each(golden.unreadable)("$name", ({ bytes_hex, result }) => {
    const { ok, count, head_seq, head_hash, first_bad_seq, reason } = verifyAuditLog(Buffer.from(bytes_hex, "hex"));
    expect({
      ok,
      count,
      head_seq: head_seq ?? null,
      head_hash: head_hash ?? null,
      first_bad_seq: first_bad_seq ?? null,
      reason: reason ?? null,
    }).toEqual(result);
  });

  it("gives the same verdict on a log handed over as text", () => {
    expect(verifyAuditLog(`${line}\n`).ok).toBe(true);
    const planted = verifyAuditLog(`${line}\n"\ud800"\n`);
    expect(planted).toMatchObject({ ok: false, count: 1, first_bad_seq: 2, reason: "unparseable line 2" });
  });

  it("reads bytes by the same line breaks", () => {
    const log = golden.chain.map((one) => JSON.stringify(one)).join("\r\n");
    expect(verifyAuditLog(Buffer.from(`\r${log}\r`, "utf8")).ok).toBe(true);
    expect(verifyAuditLog(Buffer.from(`\ufeff${log}`, "utf8")).reason).toBe("unparseable line 1");
    expect(golden.chain.length).toBeGreaterThan(1);
    expect(verifyAuditLog(Buffer.from(log.replaceAll("\r\n", "\r"), "utf8")).ok).toBe(true);
  });

  it.each([
    ["\r\n", 2],
    ["\r", 2],
    ["\n", 2],
    ["\n\n", 3],
    ["\r\r", 3],
    ["\r\n\r\n", 3],
    ["\n\r", 3],
  ])("counts the lines before %j alike in bytes and in text", (breaks, number) => {
    const log = `${line}${breaks}no record`;
    expect(verifyAuditLog(log).reason).toBe(`unparseable line ${number}`);
    expect(verifyAuditLog(Buffer.from(log)).reason).toBe(`unparseable line ${number}`);
  });

  it("counts lists as nesting, and what is only written in text not at all", () => {
    const withDetail = (detail: string) => line.replace(/"detail":\{[^}]*\}/, () => `"detail":${detail}`);
    const nested = (depth: number) => withDetail(`${"[".repeat(depth)}${"]".repeat(depth)}`);
    expect(verifyAuditLog(nested(MAX_RECORD_DEPTH - 1)).reason).toBe("record hash mismatch — content altered");
    expect(verifyAuditLog(nested(MAX_RECORD_DEPTH)).reason).toBe("unparseable line 1");
    const beside = verifyAuditLog(withDetail(`[${"[],".repeat(MAX_RECORD_DEPTH)}"${"[{".repeat(MAX_RECORD_DEPTH)}"]`));
    expect(beside.reason).toBe("record hash mismatch — content altered");
  });

  it("gives a verdict however deep a line nests", () => {
    const depth = 200_000;
    expect(verifyAuditLog(`${"[".repeat(depth)}${"]".repeat(depth)}`).reason).toBe("unparseable line 1");
  });
});

describe("a record that has no canonical form", () => {
  const refused = { ok: false, count: 1, first_bad_seq: 1, reason: "malformed record" };

  it("is malformed when it holds half a character", () => {
    // Hashed as it stands it would be a replacement character, so either could
    // be put in the other's place.
    const replaced: AuditRecord = { ...record, action: "\ufffd" };
    replaced.record_hash = computeRecordHash(canonicalPayload(replaced));
    expect(verifyRecords([replaced]).ok).toBe(true);
    expect(verifyRecords([{ ...replaced, action: "\ud800" }])).toMatchObject(refused);
  });

  it("is malformed when it holds what JSON cannot say", () => {
    expect(verifyRecords([{ ...record, detail: 1n }])).toMatchObject(refused);
  });

  it.each([Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY])("is malformed when it holds %s", (n) => {
    for (const planted of [{ detail: { n } }, { detail: { n: asPyFloat(n) } }, { ts: n }]) {
      expect(verifyRecords([{ ...record, ...planted }])).toMatchObject(refused);
    }
  });
});
