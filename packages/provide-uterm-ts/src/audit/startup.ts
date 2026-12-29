//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Checking the audit log a server starts with.
 *
 * Port of the decision in `resume_audit_chain`
 * (`provide.uterm.server.app.factory_components`) and of `cut_torn_record` and
 * `end_last_line` (`provide.uterm.server.audit_chain`): whether to raise the
 * alarm, which record to go on from, and how to mend the end of the file first.
 */

import { pyJsonLoads } from "../pycompat/index.ts";
import { endOfText, GENESIS_HASH, type HeadOptions, type VerifyLogResult, verifyAuditLog } from "./chain.ts";

/** The sequence number and hash of a log's last record. */
export type AuditHead = readonly [seq: number, hash: string];

/** What a log is worth at startup. */
export interface ResumedLog {
  /** What to raise the alarm with, where the log was tampered with or cut short. */
  alarm: { reason: string; first_bad_seq: number | undefined } | undefined;
  /** What the next record follows: the last one that is really there. */
  head: AuditHead;
  /**
   * How many records follow the remembered head in a log that is in order. More
   * than none means the last run did not shut down cleanly; say so, because it
   * is no proof of that: whoever can write the file can append to it too.
   */
  ahead: number;
  /**
   * The bytes at the end of the file that a crash left of a record. Cut them
   * off, and audit that as `audit.torn_record_cut` with their `text`.
   */
  torn: Uint8Array | undefined;
  /** Whether to end the last line, so that the next record does not go on with it. */
  needsLineEnd: boolean;
}

const LINE_END = 0x0a;

/** `json` with a number for each of the words that `json.loads` takes for one. */
function withoutNumberWords(json: string): string {
  const next = /"|-?Infinity|NaN/g;
  let [read, written] = [0, ""];
  for (let found = next.exec(json); found !== null; found = next.exec(json)) {
    if (found[0] === '"') {
      next.lastIndex = endOfText(json, found.index);
    } else {
      written += `${json.slice(read, found.index)}0`;
      read = next.lastIndex;
    }
  }
  return written + json.slice(read);
}

/**
 * Whether `bytes` may be a part of an object that was written to here: no whole
 * JSON, and only the last character may be cut.
 */
function mayGoOn(bytes: Uint8Array): boolean {
  let text: string;
  try {
    // Streaming, so that half a character at the end is held back and any
    // other byte that is no text is refused.
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes, { stream: true });
  } catch {
    return false;
  }
  if (Buffer.byteLength(text) !== bytes.length) {
    return true;
  }
  try {
    pyJsonLoads(withoutNumberWords(text));
    return false;
  } catch (error) {
    // Anything else is a parser giving up on the depth: no record of ours nests
    // that deep, so this is no part of one.
    return error instanceof SyntaxError;
  }
}

/** What is wrong with a log, without what a crash left of the record it interrupted. */
interface Judged {
  result: VerifyLogResult;
  /** The bytes of that record, if there are any. */
  torn?: Uint8Array;
}

/**
 * Set aside what a crash left of the record it interrupted, if that is all that
 * is wrong.
 *
 * That is the beginning of the next record, without a line end, behind records
 * that verify and go through the checkpoint. What is wrong with any other log is
 * no crash of ours, and stays in the file.
 */
function withoutTorn(contents: Uint8Array, asFound: VerifyLogResult, options: HeadOptions): Judged {
  const end = contents.lastIndexOf(LINE_END) + 1;
  const last = contents.subarray(end);
  const before = verifyAuditLog(contents.subarray(0, end), options);
  const begin = Buffer.from(`{"seq":${(before.head_seq ?? 0) + 1},"ts":`);
  const isBeginning = last.subarray(0, begin.length).every((byte, at) => byte === begin[at]);
  return before.ok && isBeginning && mayGoOn(last) ? { result: before, torn: last } : { result: asFound };
}

/**
 * Judge the log on disk against the head remembered from the last run.
 *
 * An alarm is raised and not thrown: refusing to start would let whoever can
 * damage the log stop the server.
 *
 * @param contents The log's bytes, or nothing where there is no file.
 * @param remembered The head the control plane kept, if it kept one.
 */
export function resumeAuditLog(contents: Uint8Array | undefined, remembered: AuditHead | undefined): ResumedLog {
  // A head without records says nothing: a run that audited nothing leaves it
  // behind, along with an empty log or none.
  const checkpoint = remembered?.[0] === 0 ? undefined : remembered;
  // A record is on disk before its head is kept, so after a crash the log goes
  // on past the kept head; it has to go through it, though, or records were cut
  // off or rewritten.
  const options = { checkpoint };
  const asFound = verifyAuditLog(contents, options);
  const { result, torn }: Judged =
    asFound.ok || contents === undefined ? { result: asFound } : withoutTorn(contents, asFound, options);
  const kept = contents?.subarray(0, contents.length - (torn?.length ?? 0));
  // No file and no head is a first start, and not a log that went missing.
  const firstStart = checkpoint === undefined && contents === undefined;
  const lastSeq = result.head_seq ?? 0;
  return {
    alarm:
      result.ok || firstStart ? undefined : { reason: result.reason as string, first_bad_seq: result.first_bad_seq },
    head: [lastSeq, result.head_hash ?? GENESIS_HASH],
    ahead: result.ok && checkpoint !== undefined ? lastSeq - checkpoint[0] : 0,
    torn,
    needsLineEnd: (kept?.at(-1) ?? LINE_END) !== LINE_END,
  };
}
