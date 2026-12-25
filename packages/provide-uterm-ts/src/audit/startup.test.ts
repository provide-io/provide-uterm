//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server makes of its audit log when it starts. */

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { type AuditHead, type AuditRecord, GENESIS_HASH, resumeAuditLog } from "./index.ts";

const golden = loadGolden<{
  chain: AuditRecord[];
  startup: {
    name: string;
    lines: string | null;
    head: AuditHead | null;
    alarm: string | null;
    ahead: number;
    resumed_seq: number;
  }[];
}>("auditchain_golden.json");

describe("an audit log a server starts with", () => {
  it("replays every row", () => expect(golden.startup).toHaveLength(15));

  it.each(golden.startup)("$name", ({ lines, head, alarm, ahead, resumed_seq }) => {
    const resumed = resumeAuditLog(lines ?? undefined, head ?? undefined);
    expect([resumed.alarm?.reason ?? null, resumed.ahead, resumed.head[0]]).toEqual([alarm, ahead, resumed_seq]);
  });

  it("goes on from the last record that is there", () => {
    const lines = golden.chain.map((record) => JSON.stringify(record)).join("\n");
    expect(resumeAuditLog(lines, undefined).head).toEqual([3, golden.chain.at(-1)?.record_hash]);
    expect(resumeAuditLog(undefined, undefined).head).toEqual([0, GENESIS_HASH]);
  });

  it("raises the alarm for a broken log nobody remembered a head of, and says where", () => {
    const resumed = resumeAuditLog("not json\n", undefined);
    expect(resumed).toEqual({
      alarm: { reason: "unparseable line 1", first_bad_seq: 1 },
      head: [0, GENESIS_HASH],
      ahead: 0,
    });
  });
});
