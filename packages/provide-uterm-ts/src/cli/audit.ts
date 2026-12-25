//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts audit verify`: whether an audit log is as it was written.
 *
 * Port of the Python module `provide.uterm.cli.audit`.
 */

import { readFileSync } from "node:fs";
import { parseArgs } from "node:util";
import { verifyAuditLog } from "../audit/index.ts";
import { type Command, parsed, type Surroundings, UsageError } from "./command.ts";

export const AUDIT_USAGE = "usage: uterm-ts audit verify PATH [--expected-seq N --expected-hash HEX]";

/** The bytes of a log, or nothing when there is none. */
function contentsOf(path: string): Uint8Array | undefined {
  try {
    return readFileSync(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return undefined;
    }
    throw new Error(`cannot read ${path}: ${(error as Error).message}`);
  }
}

/** The head a log is said to have: both halves of it, or neither. */
function headOf(seq: string | undefined, hash: string | undefined): readonly [number, string] | undefined {
  if (seq === undefined && hash === undefined) {
    return undefined;
  }
  if (seq === undefined || hash === undefined) {
    throw new UsageError("--expected-seq and --expected-hash must be given together");
  }
  if (!/^-?\d+$/.test(seq)) {
    throw new UsageError(`--expected-seq must be a whole number, got ${JSON.stringify(seq)}`);
  }
  return [Number(seq), hash];
}

async function runAudit([action, ...rest]: readonly string[], { print }: Surroundings): Promise<number> {
  if (action !== "verify") {
    throw new UsageError("an action is needed: verify");
  }
  const text = { type: "string" } as const;
  const options = { "expected-seq": text, "expected-hash": text } as const;
  const { values, positionals } = parsed(() => parseArgs({ args: rest, options, allowPositionals: true }));
  const expectedHead = headOf(values["expected-seq"], values["expected-hash"]);
  const [path, ...more] = positionals;
  if (path === undefined || more.length > 0) {
    throw new UsageError("one PATH is needed");
  }
  const found = verifyAuditLog(contentsOf(path), expectedHead && { expectedHead });
  print(
    found.ok
      ? `OK: ${found.count} records, head seq=${found.head_seq ?? "None"} hash=${found.head_hash ?? "None"}`
      : `TAMPERED: ${found.reason} at seq=${found.first_bad_seq ?? "None"}`,
  );
  return found.ok ? 0 : 1;
}

export const AUDIT: Command = { usage: AUDIT_USAGE, run: runAudit };
