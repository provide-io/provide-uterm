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
  const expectedHead = remembered?.[0] === 0 ? undefined : remembered;
  const result = verifyAuditLog(contents, expectedHead === undefined ? {} : { expectedHead });
  // No file and no head is a first start, and not a log that went missing.
  const firstStart = expectedHead === undefined && contents === undefined;
  return {
    alarm:
      result.ok || firstStart ? undefined : { reason: result.reason as string, first_bad_seq: result.first_bad_seq },
    head: [result.head_seq ?? 0, result.head_hash ?? GENESIS_HASH],
  };
}
