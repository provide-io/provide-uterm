//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which session a PAM login is.
 *
 * PAM names a login by the pid of the process that ran it, and pids are used
 * again. So an id that holds a pid also holds when that process began, or
 * something random where the system does not say. It is made once, as the login
 * opens, and kept for its close, when the process may be gone.
 */

import { randomBytes } from "node:crypto";
import type { PamEvent } from "../../pty/index.ts";

/** The most logins that are remembered. It only matters when closes go missing where no process can be asked for. */
export const MAX_LOGINS = 4096;

/** How long a login must have looked gone before it is forgotten: its close may still be on its way. */
export const GONE_GRACE_S = 60;

/** When the process of a pid began, if the system says. */
export type StartTicks = (pid: number) => number | undefined;

/** The part of an id that a terminal gives: that of `/dev/pts/3` is `3`. */
export function ttySlug(tty: string): string {
  const name = tty.slice(tty.lastIndexOf("/") + 1);
  return name.replaceAll(/[^a-zA-Z0-9]+/g, "-").replaceAll(/^-|-$/g, "") || "tty";
}

/** A new id for the login of an event. */
export function loginSessionId({ username, tty, pid, mode, captureSocket }: PamEvent, startTicks: StartTicks): string {
  const isCaptured = mode === "capture" || captureSocket !== undefined;
  if (!isCaptured && tty !== "") {
    // The one that `/api/pam-events` of another server gives the same login.
    return `pam-${username}-${ttySlug(tty)}`;
  }
  const instance = startTicks(pid) ?? `r${randomBytes(4).toString("hex")}`;
  return `pam-${username}-${isCaptured ? "capture" : "tty"}-${pid}-${instance}`;
}

interface Login {
  pid: number;
  sessionId: string;
  /** When its process began, if its id says so: only then can it be told from another one. */
  began: string | undefined;
  /** When its process was first seen gone. */
  goneSince?: number | undefined;
}

/** What the open and the close of a login have in common. */
export function loginKey({ username, pid }: PamEvent): string {
  return `${pid} ${username}`;
}

/** The logins that are open, and the id of each. */
export class OpenLogins {
  /** The oldest first. */
  readonly #open = new Map<string, Login>();
  readonly #startTicks: StartTicks;
  readonly #now: () => number;

  /** @param now Seconds, on a clock that only goes forward. */
  constructor(startTicks: StartTicks, now: () => number) {
    this.#startTicks = startTicks;
    this.#now = now;
  }

  /** Give an opening login its id. */
  open(event: PamEvent): string {
    const key = loginKey(event);
    const sessionId = loginSessionId(event, this.#startTicks);
    this.#open.delete(key);
    this.#forgetGone();
    const began = new RegExp(`-${event.pid}-(\\d+)$`).exec(sessionId)?.[1];
    this.#open.set(key, { pid: event.pid, sessionId, began });
    for (const oldest of [...this.#open.keys()].slice(0, Math.max(0, this.#open.size - MAX_LOGINS))) {
      this.#open.delete(oldest);
    }
    return sessionId;
  }

  /** The id of a closing login, which is forgotten. */
  close(event: PamEvent): string {
    const key = loginKey(event);
    const known = this.#open.get(key);
    this.#open.delete(key);
    this.#forgetGone();
    // One that opened before this server did.
    return known?.sessionId ?? loginSessionId(event, this.#startTicks);
  }

  /** Whether the login of an event still has this session. */
  has(event: PamEvent, sessionId: string): boolean {
    return this.#open.get(loginKey(event))?.sessionId === sessionId;
  }

  #forgetGone(): void {
    const now = this.#now();
    for (const [key, login] of this.#open) {
      login.goneSince = this.#isGone(login) ? (login.goneSince ?? now) : undefined;
      if (login.goneSince !== undefined && now - login.goneSince >= GONE_GRACE_S) {
        this.#open.delete(key);
      }
    }
  }

  /** Whether its process has surely ended. */
  #isGone({ pid, began }: Login): boolean {
    return began !== undefined && String(this.#startTicks(pid)) !== began;
  }
}
