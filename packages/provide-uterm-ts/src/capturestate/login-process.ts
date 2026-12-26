//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whether a login still runs, as the system has it. */

import { readFileSync } from "node:fs";
import { loginOf } from "./record.ts";

/** Where the state of a process stands in its `stat`, after its name. */
const START_TICKS = 19;

/**
 * When a process began, in clock ticks since the system did.
 *
 * Its name stands in parentheses and may hold spaces and parentheses of its
 * own; what follows the last of them has a fixed place.
 *
 * @returns Nothing where the system does not say, as on macOS.
 */
export function startTicksOf(pid: number, proc = "/proc"): number | undefined {
  if (pid <= 0) {
    return undefined;
  }
  let text: string;
  try {
    text = readFileSync(`${proc}/${pid}/stat`, "latin1");
  } catch {
    return undefined;
  }
  const field = text
    .slice(text.lastIndexOf(")") + 1)
    .trim()
    .split(/\s+/)[START_TICKS];
  return field !== undefined && /^\d+$/.test(field) ? Number(field) : undefined;
}

/** Whether the process that the id of a captured session names still runs, and no other has its number. */
export function isLoginAlive(sessionId: string, proc?: string): boolean {
  const login = loginOf(sessionId);
  return login !== undefined && startTicksOf(login.pid, proc) === login.startTicks;
}
