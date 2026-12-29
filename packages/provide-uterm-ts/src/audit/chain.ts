//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A tamper-evident audit chain.
 *
 * Port of `provide.uterm.server.audit_chain`'s verifying half. An audit log is
 * the record of who did what, so the only thing that makes it worth keeping is
 * that it can be shown not to have been edited. Each record hashes its own
 * contents together with the hash of the one before it, so a change anywhere
 * breaks every link after it.
 *
 * What that catches:
 *
 * * **A record altered** — its own hash no longer matches its contents.
 * * **A record removed, inserted or reordered** — the sequence stops being
 *   contiguous, or a link no longer points at the record before it.
 * * **The end cut off** — which nothing *inside* the log can show, since a
 *   shortened chain is perfectly valid. The caller supplies the head it
 *   expects, and a log ending anywhere else was rolled back.
 */

import { createHash } from "node:crypto";
import { asPyFloat, pyJsonDumps, pyJsonLoads, pyStrip } from "../pycompat/index.ts";

/** What the first record links to: a hash of nothing. */
export const GENESIS_HASH = "0".repeat(64);

/**
 * How deep a line of the log may nest, the record itself being 1.
 *
 * Fixed, because the depth a JSON parser gives up at is its own, and the
 * verdict on a log must not be.
 */
export const MAX_RECORD_DEPTH = 64;

/** Half a character: a surrogate that is not one of a pair. */
const LONE_SURROGATE = /\p{Cs}/u;

/** The fields every record carries, and the only ones: nothing else is hashed. */
const RECORD_KEYS = [
  "seq",
  "ts",
  "mono_ns",
  "action",
  "principal",
  "tenant_id",
  "session_id",
  "session_tenant_id",
  "source_ip",
  "detail",
  "prev_hash",
  "record_hash",
] as const;

/** One record, as it was written. */
export type AuditRecord = Record<string, unknown>;

/** Why a chain was refused. */
export type VerifyReason =
  | "malformed record"
  | "non-contiguous sequence"
  | "broken hash link"
  | "record hash mismatch — content altered"
  | "head mismatch — log truncated or rolled back";

/** What verifying a chain found. */
export interface VerifyResult {
  ok: boolean;
  /** How many records were read, including the one that failed. */
  count: number;
  head_seq: number | undefined;
  head_hash: string | undefined;
  /** The sequence number of the first record that failed, where one is readable. */
  first_bad_seq: number | undefined;
  reason: VerifyReason | undefined;
}

/**
 * The canonical bytes a record's hash is taken over.
 *
 * Everything except the record's own hash, with the keys sorted and no
 * whitespace, so two runtimes hashing the same record agree byte for byte.
 * `prev_hash` is part of it, which is what chains each record onto the last.
 */
export function canonicalPayload(record: AuditRecord): string {
  return pyJsonDumps(
    {
      seq: record.seq,
      // A `float` in the reference, and integral more often than not — so
      // without saying so it would render as an int here and the digests
      // would disagree across runtimes.
      ts: typeof record.ts === "number" ? asPyFloat(record.ts) : record.ts,
      mono_ns: record.mono_ns,
      action: record.action,
      principal: record.principal,
      tenant_id: record.tenant_id,
      session_id: record.session_id,
      session_tenant_id: record.session_tenant_id,
      source_ip: record.source_ip,
      detail: record.detail,
      prev_hash: record.prev_hash,
    },
    // Sorted and compact, and non-ASCII left as itself — the reference's
    // `json.dumps(..., sort_keys=True, separators=(",", ":"),
    // ensure_ascii=False, allow_nan=False)`.
    { sortKeys: true, ensureAscii: false, separators: [",", ":"], allowNan: false },
  );
}

/**
 * The canonical text of a record, or nothing for one that has none.
 *
 * Half a character has no UTF-8 form: hashing it would hash a replacement
 * character, and vouch for either in the place of the other.
 */
function canonicalForm(record: AuditRecord): string | undefined {
  try {
    const payload = canonicalPayload(record);
    return LONE_SURROGATE.test(payload) ? undefined : payload;
  } catch {
    return undefined;
  }
}

/** The digest of a canonical payload. Linking, not secrecy. */
export function computeRecordHash(payload: string): string {
  return createHash("sha256").update(payload).digest("hex");
}

/** A whole number, which a sequence has to be — and not a boolean. */
function isSequence(value: unknown): value is number {
  return Number.isInteger(value);
}

/**
 * A record's sequence number, for saying where a failure was.
 *
 * What a log holds may be no record at all, and then has none.
 */
function seqOf(record: AuditRecord | null): number | undefined {
  const seq: unknown = record?.seq;
  return isSequence(seq) ? seq : undefined;
}

/** A refusal, naming where and why. */
function refuse(count: number, seq: number | undefined, reason: VerifyReason): VerifyResult {
  return { ok: false, count, head_seq: undefined, head_hash: undefined, first_bad_seq: seq, reason };
}

/** What a log is held to besides its own links, which its missing end does not break. */
export interface HeadOptions {
  /** The head the log has to end with. */
  expectedHead?: readonly [number, string];
  /**
   * A head the log had once: some record must be it, and more may follow, as
   * after a crash that came before the next one was kept.
   */
  checkpoint?: readonly [number, string] | undefined;
}

/**
 * Verify that a run of records forms an unbroken chain.
 *
 * The first record sets the starting sequence number; after that it must
 * increment by one each time. Stops at the first failure and reports it rather
 * than raising — a tampered log is an answer, not an error.
 */
export function verifyRecords(
  records: Iterable<AuditRecord>,
  options: HeadOptions & { genesis?: string } = {},
): VerifyResult {
  let previous = options.genesis ?? GENESIS_HASH;
  let expectedSeq: number | undefined;
  let count = 0;
  let lastSeq: number | undefined;
  let lastHash: string | undefined;
  const isLast = ([wantSeq, wantHash]: readonly [number, string]) => lastSeq === wantSeq && lastHash === wantHash;
  let checkpointMissing = options.checkpoint !== undefined;

  for (const record of records) {
    count += 1;
    // The hash is taken over the known fields alone, so another one could be
    // written into a sealed record without breaking anything.
    const fields = Object.keys(record ?? {});
    if (fields.length !== RECORD_KEYS.length || !RECORD_KEYS.every((key) => fields.includes(key))) {
      return refuse(count, seqOf(record), "malformed record");
    }
    const seq = record.seq;
    if (!isSequence(seq)) {
      // Reported without a sequence number, because the one it carries is not
      // one — saying "at seq 2" of a record whose seq is the string "2" would
      // be repeating the tampering back.
      return refuse(count, seqOf(record), "malformed record");
    }

    expectedSeq ??= seq;
    if (seq !== expectedSeq) {
      return refuse(count, seq, "non-contiguous sequence");
    }
    if (record.prev_hash !== previous) {
      return refuse(count, seq, "broken hash link");
    }
    const payload = canonicalForm(record);
    if (payload === undefined) {
      return refuse(count, seq, "malformed record");
    }
    if (computeRecordHash(payload) !== record.record_hash) {
      return refuse(count, seq, "record hash mismatch — content altered");
    }

    previous = record.record_hash as string;
    lastSeq = seq;
    lastHash = record.record_hash as string;
    expectedSeq += 1;
    if (options.checkpoint !== undefined && isLast(options.checkpoint)) {
      checkpointMissing = false;
    }
  }

  if (checkpointMissing || (options.expectedHead !== undefined && !isLast(options.expectedHead))) {
    // The only tampering the log itself cannot show: a chain with its end
    // cut off is a perfectly valid chain.
    return {
      ok: false,
      count,
      head_seq: lastSeq,
      head_hash: lastHash,
      first_bad_seq: lastSeq,
      reason: "head mismatch — log truncated or rolled back",
    };
  }

  return { ok: true, count, head_seq: lastSeq, head_hash: lastHash, first_bad_seq: undefined, reason: undefined };
}

/**
 * Where the text ends that `json` has at `start`, its quotes included.
 *
 * Looked for from one escape to the next: a pattern of the whole text gives up
 * on one with millions of them. Text that has no end goes to the end of `json`.
 */
export function endOfText(json: string, start: number): number {
  const special = /["\\]/g;
  special.lastIndex = start + 1;
  for (let found = special.exec(json); found !== null; found = special.exec(json)) {
    if (found[0] === '"') {
      return special.lastIndex;
    }
    special.lastIndex += 1;
  }
  return json.length;
}

const isColonNext = (json: string, at: number): boolean => {
  const colon = /\s*:/y;
  colon.lastIndex = at;
  return colon.test(json);
};

/**
 * How deep `json` nests, or nothing when an object in it names a field twice.
 *
 * A parser keeps the last of two, so the hash vouches for that one while a
 * reader that keeps the first is shown something nobody signed.
 *
 * @param json Text already known to parse.
 */
function nestingOf(json: string): number | undefined {
  const open: Set<string>[] = [];
  let deepest = 0;
  const next = /["{}[\]]/g;
  for (let found = next.exec(json); found !== null; found = next.exec(json)) {
    const token = found[0];
    if (token === "{" || token === "[") {
      open.push(new Set());
      deepest = Math.max(deepest, open.length);
    } else if (token === "}" || token === "]") {
      open.pop();
    } else {
      next.lastIndex = endOfText(json, found.index);
      if (isColonNext(json, next.lastIndex)) {
        const fields = open.at(-1) as Set<string>;
        // Decoded, since an escape spells the same name another way.
        const field = JSON.parse(json.slice(found.index, next.lastIndex)) as string;
        if (fields.has(field)) {
          return undefined;
        }
        fields.add(field);
      }
    }
  }
  return deepest;
}

/**
 * The breaks a text file is read by, not `str.splitlines`: records are not
 * escaped to ASCII, so a line separator inside one is part of its text.
 */
const LINE_BREAK = /\r\n|\r|\n/;
const LF = 0x0a;
const CR = 0x0d;

/** The lines of a log, with nothing for one that is not text. */
function linesOf(contents: string | Uint8Array): (string | undefined)[] {
  if (typeof contents === "string") {
    return contents.split(LINE_BREAK).map((line) => (LONE_SURROGATE.test(line) ? undefined : line));
  }
  // Split as bytes, so that a bad one spoils its own line and no other.
  // A string could not hold the log of a busy year.
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const lines: (string | undefined)[] = [];
  let start = 0;
  for (let at = 0; at <= contents.length; at += 1) {
    if (at === contents.length || contents[at] === LF || contents[at] === CR) {
      try {
        lines.push(decoder.decode(contents.subarray(start, at)));
      } catch {
        lines.push(undefined);
      }
      at += contents[at] === CR && contents[at + 1] === LF ? 1 : 0;
      start = at + 1;
    }
  }
  return lines;
}

/**
 * Whether text that parsed says something that another verifier could not read:
 * half a character, which an escape can spell, or a number as large as `1e999`.
 */
function saysTheUnreadable(parsed: unknown): boolean {
  try {
    return LONE_SURROGATE.test(pyJsonDumps(parsed, { ensureAscii: false, allowNan: false }));
  } catch {
    return true;
  }
}

/**
 * One line of a log as a record, or why it is none: it is not JSON, says
 * something no other verifier could read, or names a field twice.
 */
function parseLine(line: string): { record: AuditRecord } | { problem: string } {
  let parsed: unknown;
  try {
    // Keeping what the hash was taken over: `1.0`, and integers past 2**53.
    parsed = pyJsonLoads(line);
  } catch {
    return { problem: "unparseable" };
  }
  const depth = nestingOf(line);
  if (depth === undefined) {
    return { problem: "duplicate field on" };
  }
  return depth > MAX_RECORD_DEPTH || saysTheUnreadable(parsed)
    ? { problem: "unparseable" }
    : { record: parsed as AuditRecord };
}

/** One line of a log as a verifier reads it, or nothing when none could. */
export function readRecord(line: string): AuditRecord | undefined {
  const read = parseLine(line);
  return "record" in read ? read.record : undefined;
}

/** What verifying a written log found, including one that will not parse. */
export interface VerifyLogResult extends Omit<VerifyResult, "reason"> {
  reason: VerifyReason | string | undefined;
}

/**
 * Verify a log as it was written: one JSON record per line.
 *
 * A blank line is skipped. One that is not UTF-8, not JSON, holds half a
 * character or a number that is not finite, or nests deeper than {@link MAX_RECORD_DEPTH} is named by its
 * number, because "somewhere in this file" is not something an operator can act
 * on. A missing file is reported rather than raised.
 *
 * @param contents The file as it is on disk. Hand over its bytes: decoding them
 *   first would hide the ones that are not text.
 */
export function verifyAuditLog(contents: string | Uint8Array | undefined, options: HeadOptions = {}): VerifyLogResult {
  if (contents === undefined) {
    return {
      ok: false,
      count: 0,
      head_seq: undefined,
      head_hash: undefined,
      first_bad_seq: undefined,
      reason: "audit log not found",
    };
  }

  const records: AuditRecord[] = [];
  for (const [index, raw] of linesOf(contents).entries()) {
    const refuseLine = (reason: string): VerifyLogResult => ({
      ok: false,
      count: records.length,
      head_seq: undefined,
      head_hash: undefined,
      // Numbered from one, as an operator would count them.
      first_bad_seq: index + 1,
      reason: `${reason} line ${index + 1}`,
    });
    if (raw === undefined) {
      return refuseLine("unparseable");
    }
    const line = pyStrip(raw);
    if (line === "") {
      continue;
    }
    const read = parseLine(line);
    if ("problem" in read) {
      return refuseLine(read.problem);
    }
    records.push(read.record);
  }

  return verifyRecords(records, options);
}
