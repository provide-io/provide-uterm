//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import {
  chmodSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { scratch } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { SAMPLES_RETENTION_S, SampleFile } from "./samples.ts";

const NOW = new Date(2026, 0, 2, 3, 4, 5).getTime() / 1000;
const NAME = "swarm_timeseries_20260102_030405";

describe("the file of samples", () => {
  it("is named for the time it was begun, and has a line for each sample", () => {
    const directory = join(scratch(), "metrics");
    const file = new SampleFile(directory, NOW, recording().logger);
    expect(file.path).toBe(join(directory, `${NAME}.jsonl`));
    expect(file.read(5)).toBeUndefined();
    file.write({ a: 1 });
    file.write({ b: "ü" });
    expect(file.read(5)).toBe('{"a":1}\n{"b":"ü"}\n');
  });

  it("is put aside when it is long, over nothing that is there", () => {
    const directory = scratch();
    const { logger, events } = recording();
    writeFileSync(join(directory, `${NAME}_1.jsonl`), "old");
    const file = new SampleFile(directory, NOW, logger, 10);
    file.write({ first: 1 });
    file.write({ second: 1 });
    expect(readdirSync(directory).sort()).toEqual([`${NAME}_1.jsonl`, `${NAME}_2.jsonl`, `${NAME}_3.jsonl`]);
    expect(readFileSync(join(directory, `${NAME}_1.jsonl`), "utf8")).toBe("old");
    expect(events("timeseries_rotated")).toHaveLength(2);
    expect(file.read(1)).toBeUndefined();
  });

  it("deletes those that are old, and nothing else", () => {
    const directory = scratch();
    const old = NOW - SAMPLES_RETENTION_S - 1;
    for (const [name, modified] of [
      ["swarm_timeseries_a.jsonl", old],
      ["swarm_timeseries_b.jsonl", old + 2],
      ["notes.jsonl", old],
      [`${NAME}.jsonl`, old],
    ] as const) {
      writeFileSync(join(directory, name), "");
      utimesSync(join(directory, name), modified, modified);
    }
    const leadsNowhere = "swarm_timeseries_c.jsonl";
    symlinkSync(join(directory, "nowhere"), join(directory, leadsNowhere));
    const { logger, events } = recording();
    new SampleFile(directory, NOW, logger);
    expect(readdirSync(directory).sort()).toEqual([
      "notes.jsonl",
      `${NAME}.jsonl`,
      "swarm_timeseries_b.jsonl",
      leadsNowhere,
    ]);
    expect(events("timeseries_cleanup")).toEqual([{ path: join(directory, "swarm_timeseries_a.jsonl") }]);
  });

  it("goes without a sample it cannot write, and has none to give that cannot be read", () => {
    const directory = scratch();
    const { logger, events } = recording();
    const file = new SampleFile(directory, NOW, logger);
    mkdirSync(file.path);
    file.write({ a: 1 });
    expect(events("failed_to_write_timeseries_sample")).toHaveLength(1);
    rmSync(file.path, { recursive: true });
    file.write({ a: 1 });
    chmodSync(file.path, 0);
    expect(file.read(5)).toBe("");
    expect(existsSync(file.path)).toBe(true);
  });

  it("gives the end of a long one, with all the lines that are asked for", () => {
    const file = new SampleFile(scratch(), NOW, recording().logger);
    const lines = Array.from({ length: 5000 }, (_, index) => JSON.stringify({ index, pad: "x".repeat(50) }));
    writeFileSync(file.path, `${lines.join("\n")}\n`);
    const tail = file.read(1500) as string;
    expect(tail.length).toBeLessThan(200_000);
    expect(tail.trimEnd().split("\n").slice(-1500)).toEqual(lines.slice(-1500));
  });
});
