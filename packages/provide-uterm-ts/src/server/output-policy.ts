//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is hidden from whom in what a terminal shows. */

import type { BrowserRole, OutputRules } from "../hub/index.ts";
import type { RedactionRule } from "../redaction/index.ts";
import type { RoleHolder } from "./policy-role.ts";

/** Whoever reads: a browser or a request, with the principal behind it. */
export interface Reader {
  readonly principal: RoleHolder;
  /** Whether it is there to watch a public session of a tenant that its person is not of. */
  readonly onlyWatches?: boolean;
}

/** What `role` may not see of what `workerId` shows. The role is the one on this server, not the one in a session. */
export type OutputPolicy = (reader: { workerId: string; role: BrowserRole }) => Promise<readonly RedactionRule[]>;

/** What must be hidden from a reader is not known, so nothing can be shown. */
export class OutputPolicyUnavailableError extends Error {
  readonly workerId: string;

  constructor(workerId: string, cause: unknown) {
    super(String(cause), { cause });
    this.workerId = workerId;
  }
}

/**
 * The policy as the hub's services ask it, whose readers are the connections they write to.
 *
 * It throws an {@link OutputPolicyUnavailableError} when it cannot be asked.
 *
 * @param roleOf What the policy is told of a caller.
 */
export function rulesOf(
  policy: OutputPolicy | undefined,
  roleOf: (caller: RoleHolder) => BrowserRole,
): OutputRules | undefined {
  return (
    policy &&
    (async ({ workerId, ws }) => {
      const role = roleOf((ws as Reader).principal);
      try {
        return await policy({ workerId, role });
      } catch (error) {
        throw new OutputPolicyUnavailableError(workerId, error);
      }
    })
  );
}
