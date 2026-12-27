//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The samples of a fleet, one JSON line each, in a file of their own for each start.
 *
 * Port of the writing half of `provide.uterm.manager.timeseries.manager`. What
 * reads them back is in `timeseries.ts`.
 */

import {
  appendFileSync,
  closeSync,
  existsSync,
  fstatSync,
  mkdirSync,
  openSync,
  readdirSync,
  readSync,
  renameSync,
  rmSync,
  statSync,
} from "node:fs";
import { join } from "node:path";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import type { TimeseriesSource } from "./timeseries.ts";

/** From which size on a file of samples is put aside. */
export const SAMPLES_MAX_BYTES = 50 * 1024 * 1024;

/** How long a file of samples is kept, in seconds. */
export const SAMPLES_RETENTION_S = 7 * 86_400;

const CHUNK_BYTES = 64 * 1024;

/** The most that is read of a file at once, whatever is in it. */
const MAX_TAIL_BYTES = 64 * 1024 * 1024;

const NAME = /^swarm_timeseries_.*\.jsonl$/;

/** `now` as part of a file's name, in the time of this place. */
function stamp(now: number): string {
  const at = new Date(now * 1000);
  const [year, ...rest] = [
    at.getFullYear(),
    at.getMonth() + 1,
    at.getDate(),
    at.getHours(),
    at.getMinutes(),
    at.getSeconds(),
  ];
  const [month, day, ...time] = rest.map((part) => String(part).padStart(2, "0"));
  return `${year}${month}${day}_${time.join("")}`;
}

/** Where samples go, and where they are kept. */
export class SampleFile implements TimeseriesSource {
  readonly path: string;
  readonly #directory: string;
  readonly #logger: Logger;
  readonly #maxBytes: number;
  #setAside = 0;

  /** Begin a file in `directory`, and delete those that are old. */
  constructor(directory: string, now: number, logger: Logger, maxBytes = SAMPLES_MAX_BYTES) {
    this.#directory = directory;
    this.#logger = logger;
    this.#maxBytes = maxBytes;
    mkdirSync(directory, { recursive: true });
    this.path = join(directory, `swarm_timeseries_${stamp(now)}.jsonl`);
    this.#deleteOlderThan(now - SAMPLES_RETENTION_S);
  }

  /** Add a sample. One that cannot be written is one fewer, and no more than that. */
  write(row: Record<string, unknown>): void {
    try {
      appendFileSync(this.path, `${JSON.stringify(row)}\n`);
      if (statSync(this.path).size > this.#maxBytes) {
        this.#putAside();
      }
    } catch (error) {
      this.#logger.error({ error: diagnosticCode(error) }, "failed_to_write_timeseries_sample");
    }
  }

  read(lines: number): string | undefined {
    if (!existsSync(this.path)) {
      return undefined;
    }
    try {
      const file = openSync(this.path, "r");
      try {
        return tailOf(file, lines).toString();
      } finally {
        closeSync(file);
      }
    } catch {
      return "";
    }
  }

  #putAside(): void {
    let archived: string;
    do {
      this.#setAside += 1;
      archived = this.path.replace(/\.jsonl$/, `_${this.#setAside}.jsonl`);
    } while (existsSync(archived));
    renameSync(this.path, archived);
    this.#logger.info({ archived }, "timeseries_rotated");
  }

  #deleteOlderThan(cutoff: number): void {
    for (const name of readdirSync(this.#directory).filter((one) => NAME.test(one))) {
      const path = join(this.#directory, name);
      const modified = statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? Number.POSITIVE_INFINITY;
      if (path !== this.path && modified < cutoff * 1000) {
        rmSync(path, { force: true });
        this.#logger.info({ path }, "timeseries_cleanup");
      }
    }
  }
}

/** The end of an open file, which holds more than `lines` lines if the file does. */
function tailOf(file: number, lines: number): Buffer {
  let position = fstatSync(file).size;
  let tail = Buffer.alloc(0);
  let breaks = 0;
  while (position > 0 && breaks <= lines && tail.length < MAX_TAIL_BYTES) {
    const size = Math.min(CHUNK_BYTES, position);
    const chunk = Buffer.alloc(size);
    position -= size;
    readSync(file, chunk, 0, size, position);
    breaks += chunk.toString("latin1").split("\n").length - 1;
    tail = Buffer.concat([chunk, tail]);
  }
  return tail;
}
