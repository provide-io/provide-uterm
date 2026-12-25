//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Checking the audit log a server starts with.
 *
 * Port of the decision in `resume_audit_chain`
 * (`provide.uterm.server.app.factory_components`): whether to raise the alarm,
 * and which record to go on from.
 */

import { GENESIS_HASH, verifyAuditLog } from "./chain.ts";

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
export function resumeAuditLog(
  contents: string | Uint8Array | undefined,
  remembered: AuditHead | undefined,
): ResumedLog {
  // A head without records says nothing: a run that audited nothing leaves it
  // behind, along with an empty log or none.
  const checkpoint = remembered?.[0] === 0 ? undefined : remembered;
  // A record is on disk before its head is kept, so after a crash the log goes
  // on past the kept head; it has to go through it, though, or records were cut
  // off or rewritten.
  const result = verifyAuditLog(contents, checkpoint === undefined ? {} : { checkpoint });
  // No file and no head is a first start, and not a log that went missing.
  const firstStart = checkpoint === undefined && contents === undefined;
  const lastSeq = result.head_seq ?? 0;
  return {
    alarm:
      result.ok || firstStart ? undefined : { reason: result.reason as string, first_bad_seq: result.first_bad_seq },
    head: [lastSeq, result.head_hash ?? GENESIS_HASH],
    ahead: result.ok && checkpoint !== undefined ? lastSeq - checkpoint[0] : 0,
  };
}
