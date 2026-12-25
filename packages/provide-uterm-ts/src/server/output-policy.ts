//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is hidden from whom in what a terminal shows. */

import type { BrowserRole, OutputRules } from "../hub/index.ts";
import type { RedactionRule } from "../redaction/index.ts";
import { type AuthorizablePrincipal, highestRole } from "./authorization.ts";

/** Whoever reads: a browser or a request, with the principal behind it. */
export interface Reader {
  readonly principal: Pick<AuthorizablePrincipal, "roles">;
}

/** What `role` may not see of what `workerId` shows. The role is the one on this server, not the one in a session. */
export type OutputPolicy = (reader: { workerId: string; role: BrowserRole }) => Promise<readonly RedactionRule[]>;

/** The policy as the hub's services ask it, whose readers are the connections they write to. */
export function rulesOf(policy: OutputPolicy | undefined): OutputRules | undefined {
  return policy && (({ workerId, ws }) => policy({ workerId, role: highestRole((ws as Reader).principal) }));
}
