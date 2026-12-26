//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { makeControlTransfer } from "../deckmux/protocol.ts";
/** A browser's queue is private to its socket. The object keeps it, the owner
 * and the timer only in memory. Eviction cancels the turn and discards keys. */
import { TransferManager } from "../deckmux/transfer.ts";
import type { Session } from "./session.ts";
import { presenceSync } from "./session-lifecycle.ts";
import { wsKey } from "./socket-registry.ts";
import { monotonicNow, type RuntimeSocket, wallNow } from "./workerd.ts";

export function turnSettings(fields: Record<string, unknown>): string | Record<string, unknown> {
  for (const key of ["presence", "keystroke_replay_confirm"]) {
    if (key in fields && typeof fields[key] !== "boolean") return `${key} must be a boolean`;
  }
  const { auto_transfer_idle_s: idle = 30, keystroke_queue: queue = "display" } = fields;
  if (typeof idle !== "number" || !Number.isInteger(idle) || idle < 0)
    return "auto_transfer_idle_s must be a non-negative integer";
  if (queue !== "display" && queue !== "replay") return "keystroke_queue must be 'display' or 'replay'";
  return Object.fromEntries(
    ["presence", "auto_transfer_idle_s", "keystroke_queue", "keystroke_replay_confirm"]
      .filter((k) => k in fields)
      .map((k) => [k, fields[k]]),
  );
}

export class WorkerTurns {
  readonly #session: Session;
  #owner = "";
  #started = 0;
  #warned = false;
  #timer: ReturnType<typeof setTimeout> | undefined;
  readonly #waiting = new Set<string>();
  #buffers = new TransferManager();

  constructor(session: Session) {
    this.#session = session;
  }

  #config() {
    const { config, entry } = this.#session;
    return {
      deckmux_auto_transfer_idle_s:
        (entry.turns.auto_transfer_idle_s as number | undefined) ?? config.deckmux_auto_transfer_idle_s,
      deckmux_keystroke_queue: (entry.turns.keystroke_queue as string | undefined) ?? config.deckmux_keystroke_queue,
      deckmux_keystroke_replay_confirm:
        (entry.turns.keystroke_replay_confirm as boolean | undefined) ?? config.deckmux_keystroke_replay_confirm,
    };
  }

  sync(socket: RuntimeSocket): void {
    const session = this.#session;
    if (!session.meets(socket)) return;
    const ids = session.registry.presenceIds({
      exclude: socket,
      liveSockets: () => session.browsers.filter((peer) => session.meets(peer)),
    });
    session.send(socket, {
      ...presenceSync(ids, this.#config(), wallNow()),
      your_id: wsKey(socket),
      ...(this.#owner ? { owner_id: this.#owner } : {}),
    });
  }

  reset(): void {
    clearTimeout(this.#timer);
    this.#owner = "";
    this.#waiting.clear();
    this.#buffers = new TransferManager();
    this.#warned = false;
  }

  leave(socket: RuntimeSocket): void {
    const key = wsKey(socket);
    if (key === this.#owner) this.#owner = "";
    this.#waiting.delete(key);
    this.#buffers.clearQueue(key);
    this.#schedule();
  }

  activity(socket: RuntimeSocket): void {
    if (wsKey(socket) === this.#owner) {
      this.#started = monotonicNow();
      this.#warned = false;
      this.#schedule();
    }
  }

  #eligible(socket: RuntimeSocket): boolean {
    const role = this.#session.roleOf(socket);
    return (
      this.#session.meets(socket) &&
      (role === "admin" || (role === "operator" && this.#session.state.inputMode === "open"))
    );
  }

  handle(socket: RuntimeSocket, frame: Record<string, unknown>): void {
    if (!this.#eligible(socket)) return;
    const key = wsKey(socket);
    if (frame.type === "control_request") {
      if (!this.#owner || key === this.#owner) {
        this.#transfer(this.#owner ? "" : key, false);
        return;
      }
      this.#waiting.add(key);
      this.#schedule();
    } else if (!this.#owner) {
      // An evicted runtime can leave a browser remembering an old turn.
      this.sync(socket);
    } else if (key !== this.#owner && typeof frame.keys === "string" && frame.keys) {
      const display = this.#buffers.queueKeystroke(key, frame.keys);
      this.#waiting.add(key);
      this.#schedule();
      this.#session.send(socket, { type: "presence_update", user_id: key, queued_keys: display });
    }
  }

  #schedule(): void {
    clearTimeout(this.#timer);
    if (!this.#owner || !this.#waiting.size) {
      this.#warned = false;
      return;
    }
    const limit = this.#config().deckmux_auto_transfer_idle_s;
    if (!limit) return;
    const delay = limit - (this.#warned ? 0 : 10) - (monotonicNow() - this.#started);
    this.#timer = setTimeout(() => this.#tick(), Math.max(0, Math.min(86400000, Math.ceil(delay * 1000))));
  }

  #tick(): void {
    const people = new Map(this.#session.browsers.filter((ws) => this.#session.meets(ws)).map((ws) => [wsKey(ws), ws]));
    const owner = people.get(this.#owner);
    if (!owner) {
      this.reset();
      return;
    }
    for (const key of this.#waiting) {
      const socket = people.get(key);
      if (!socket || !this.#eligible(socket)) {
        this.#waiting.delete(key);
        this.#buffers.clearQueue(key);
        continue;
      }
      const left = this.#config().deckmux_auto_transfer_idle_s - (monotonicNow() - this.#started);
      if (left <= 0) {
        this.#transfer(key, true);
        return;
      }
      if (left <= 10 && !this.#warned) {
        this.#warned = true;
        this.#session.send(owner, {
          type: "auto_transfer_warning",
          from_user_id: this.#owner,
          to_user_id: key,
          seconds_remaining: Math.ceil(left),
        });
      }
      break;
    }
    this.#schedule();
  }

  #transfer(key: string, idle: boolean): void {
    const old = this.#owner;
    this.#owner = key;
    this.#started = monotonicNow();
    this.#warned = false;
    this.#waiting.delete(key);
    const keys =
      this.#config().deckmux_keystroke_queue === "replay"
        ? this.#buffers.flushQueue(key)
        : this.#buffers.getQueueDisplay(key);
    this.#buffers.clearQueue(key);
    this.#schedule();
    for (const peer of this.#session.browsers) {
      if (this.#session.meets(peer))
        this.#session.send(
          peer,
          makeControlTransfer(old, key, idle ? "auto_idle" : "handover", wsKey(peer) === key ? keys : ""),
        );
    }
  }
}
