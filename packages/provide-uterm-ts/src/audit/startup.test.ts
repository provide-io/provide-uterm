//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server makes of its audit log when it starts, and of what another wrote to it. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { type AuditHead, type AuditRecord, GENESIS_HASH, resumeAuditLog, verifyAuditLog } from "./index.ts";

/** A log at startup, what is made of it, and what was wrong with its end. */
interface StartupRow {
  name: string;
  lines: string | null;
  head: AuditHead | null;
  alarm: string | null;
  ahead: number;
  resumed_seq: number;
}

const golden = loadGolden<{
  chain: AuditRecord[];
  startup: StartupRow[];
  torn: (StartupRow & { lines: string; cut: string | null; log: string })[];
  torn_bytes: {
    name: string;
    lines_hex: string;
    log_hex: string;
    head: AuditHead;
    alarm: string | null;
    resumed_seq: number;
    cut: string | null;
  }[];
  written: { name: string; line: string }[];
}>("auditchain_golden.json");

const bytes = (text: string) => Buffer.from(text, "utf8");

describe("an audit log a server starts with", () => {
  it("replays every row", () => expect(golden.startup).toHaveLength(15));

  it.each(golden.startup)("$name", ({ lines, head, alarm, ahead, resumed_seq }) => {
    const resumed = resumeAuditLog(lines === null ? undefined : bytes(lines), head ?? undefined);
    expect([resumed.alarm?.reason ?? null, resumed.ahead, resumed.head[0]]).toEqual([alarm, ahead, resumed_seq]);
  });

  it("goes on from the last record that is there", () => {
    const lines = golden.chain.map((record) => JSON.stringify(record)).join("\n");
    expect(resumeAuditLog(bytes(lines), undefined).head).toEqual([3, golden.chain.at(-1)?.record_hash]);
    expect(resumeAuditLog(undefined, undefined).head).toEqual([0, GENESIS_HASH]);
  });

  it("raises the alarm for a broken log nobody remembered a head of, and says where", () => {
    expect(resumeAuditLog(bytes("not json\n"), undefined)).toEqual({
      alarm: { reason: "unparseable line 1", first_bad_seq: 1 },
      head: [0, GENESIS_HASH],
      ahead: 0,
      torn: undefined,
      needsLineEnd: false,
    });
  });
});

describe("the last line of a log a crash cut off", () => {
  it("replays every row", () => expect(golden.torn).toHaveLength(18));

  it.each(golden.torn)("$name", ({ lines, head, alarm, ahead, resumed_seq, cut, log }) => {
    const contents = bytes(lines);
    const resumed = resumeAuditLog(contents, head ?? undefined);
    expect([resumed.alarm?.reason ?? null, resumed.ahead, resumed.head[0]]).toEqual([alarm, ahead, resumed_seq]);
    expect(resumed.torn === undefined ? null : Buffer.from(resumed.torn).toString("utf8")).toBe(cut);
    // The file, mended as it says.
    const kept = contents.subarray(0, contents.length - (resumed.torn?.length ?? 0));
    expect(`${kept.toString("utf8")}${resumed.needsLineEnd ? "\n" : ""}`).toBe(log);
  });

  it("replays every row of bytes", () => expect(golden.torn_bytes).toHaveLength(7));

  it.each(golden.torn_bytes)("$name", ({ lines_hex, log_hex, head, alarm, resumed_seq, cut }) => {
    const contents = Buffer.from(lines_hex, "hex");
    const resumed = resumeAuditLog(contents, head);
    expect([resumed.alarm?.reason ?? null, resumed.head[0]]).toEqual([alarm, resumed_seq]);
    expect(resumed.torn === undefined ? null : Buffer.from(resumed.torn).toString("utf8")).toBe(cut);
    const kept = contents.subarray(0, contents.length - (resumed.torn?.length ?? 0));
    const mended = Buffer.concat([kept, bytes(resumed.needsLineEnd ? "\n" : "")]);
    expect(mended.toString("hex")).toBe(log_hex);
  });

  /** The log's first record, and the beginning of a second one. */
  const [first] = golden.chain as [AuditRecord];
  const whole = `${JSON.stringify(first).replace('"ts":1700000000,', '"ts":1700000000.0,')}\n`;

  it("may end within a character", () => {
    const begun = Buffer.concat([bytes(`${whole}{"seq":2,"ts":1.0,"principal":"`), Buffer.from([0xe2, 0x98])]);
    const resumed = resumeAuditLog(begun, undefined);
    expect(resumed.alarm).toBeUndefined();
    expect(resumed.head[0]).toBe(1);
    expect(resumed.torn).toEqual(begun.subarray(bytes(whole).length));
    expect(resumed.needsLineEnd).toBe(false);
  });

  it("may end within a character that follows a whole one", () => {
    const begun = Buffer.concat([bytes(`${whole}{"seq":2,"ts":1.0}`), Buffer.from([0xe2, 0x98])]);
    expect(resumeAuditLog(begun, undefined).torn).toEqual(begun.subarray(bytes(whole).length));
  });

  it("is no part of a record if it nests past what a parser follows", () => {
    const deep = `{"seq":2,"ts":${"[".repeat(200_000)}${"]".repeat(200_000)}}`;
    const resumed = resumeAuditLog(bytes(whole + deep), undefined);
    expect(resumed).toMatchObject({ alarm: { first_bad_seq: 2 }, torn: undefined, needsLineEnd: true });
  });

  it("is a part of a record if a number's word is all that would make it whole", () => {
    const line = '{"seq":2,"ts":1.0,"action":"\\uNaN000"}';
    expect(resumeAuditLog(bytes(whole + line), undefined)).toMatchObject({ alarm: undefined, torn: bytes(line) });
  });

  it.each(['{"seq":2,"ts":1.0} ', '{"seq":2,"ts":Infinity}', '{"seq":2,"ts":-Infinity,"detail":{"\\"NaN":NaN}}'])(
    "is no part of a record if it is whole: %j",
    (line) => {
      const resumed = resumeAuditLog(bytes(whole + line), undefined);
      expect(resumed).toMatchObject({ alarm: { first_bad_seq: 2 }, torn: undefined, needsLineEnd: true });
    },
  );
});

describe("what a server writes to its audit log", () => {
  it("replays every row", () => expect(golden.written).toHaveLength(10));

  it.each(golden.written)("verifies: $name", ({ line }) => {
    const { record_hash } = JSON.parse(line) as { record_hash: string };
    expect(verifyAuditLog(bytes(line))).toMatchObject({ ok: true, count: 1, head_seq: 1, head_hash: record_hash });
  });
});
