//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** An advisory turn grants no authority over the session. Queues belong to individual browser sockets. */
import { makeControlTransfer, type PresenceStore, TransferManager } from "../deckmux/index.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionDefinition } from "./session-status.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

export class AdvisoryTurn {
  readonly peers = new Map<BrowserPeer, string>();
  readonly #waiting = new Map<BrowserPeer, TransferManager>();
  #timer: ReturnType<typeof setTimeout> | undefined;
  #started = performance.now();
  #warned = false;

  readonly hub: SessionHub;
  readonly name: string;
  readonly store: PresenceStore;
  readonly definition: SessionDefinition | undefined;
  constructor(hub: SessionHub, name: string, store: PresenceStore, definition: SessionDefinition | undefined) {
    this.hub = hub;
    this.name = name;
    this.store = store;
    this.definition = definition;
  }

  #eligible(peer: BrowserPeer): boolean {
    const state = this.hub.registry.get(this.name);
    const role = state?.browsers.get(peer);
    return role === "admin" || (role === "operator" && state?.inputMode === "open");
  }

  reset(): void {
    clearTimeout(this.#timer);
    this.#waiting.clear();
    this.#warned = false;
    this.store.clearOwner();
  }

  leave(peer: BrowserPeer): void {
    this.#waiting.delete(peer);
    this.peers.delete(peer);
    this.#schedule();
  }

  activity(peer: BrowserPeer): void {
    if (this.store.getOwner()?.userId === this.peers.get(peer)) {
      this.#started = performance.now();
      this.#warned = false;
      this.#schedule();
    }
  }

  async handle(peer: BrowserPeer, message: Record<string, unknown>): Promise<void> {
    const user = this.peers.get(peer);
    if (!user || !this.#eligible(peer)) return;
    const owner = this.store.getOwner();
    const mine = owner?.userId === user;
    if (message.type === "control_request" && (!owner || mine)) {
      await this.#transfer(mine ? undefined : peer, false);
      return;
    }
    const keys = message.keys;
    const waiting = this.#waiting.get(peer) ?? new TransferManager();
    if (message.type === "queued_input") {
      if (mine || typeof keys !== "string" || !keys) return;
      const display = waiting.queueKeystroke(user, keys);
      this.#waiting.set(peer, waiting);
      this.#schedule();
      await peer.tell({ type: "presence_update", user_id: user, queued_keys: display });
    } else {
      this.#waiting.set(peer, waiting);
      this.#schedule();
    }
  }

  #schedule(): void {
    clearTimeout(this.#timer);
    const limit = this.definition?.auto_transfer_idle_s ?? 30;
    if (limit <= 0 || !this.#waiting.size || !this.store.getOwner()) {
      this.#warned = false;
      return;
    }
    const delay = this.#started + (limit - (this.#warned ? 0 : 10)) * 1000 - performance.now();
    this.#timer = setTimeout(() => void this.#tick(limit), Math.min(86400000, Math.max(0, Math.ceil(delay))));
    this.#timer.unref();
  }

  async #tick(limit: number): Promise<void> {
    const owner = this.store.getOwner();
    if (!owner) return;
    for (const peer of this.#waiting.keys()) {
      if (!this.#eligible(peer)) {
        this.#waiting.delete(peer);
        continue;
      }
      const left = limit - (performance.now() - this.#started) / 1000;
      if (left <= 0) return await this.#transfer(peer, true);
      if (left <= 10 && !this.#warned) {
        this.#warned = true;
        this.#schedule();
        await this.#tell(
          {
            type: "auto_transfer_warning",
            from_user_id: owner.userId,
            to_user_id: this.peers.get(peer),
            seconds_remaining: Math.ceil(left),
          },
          new Set([...this.peers].filter(([, id]) => id === owner.userId).map(([socket]) => socket)),
        );
        return;
      }
      break;
    }
    this.#schedule();
  }

  async #tell(frame: Record<string, unknown>, peers: Set<BrowserPeer>): Promise<void> {
    const state = this.hub.registry.get(this.name);
    if (state && peers.size) await this.hub.router.tellOnly(this.name, frame, state, peers);
  }

  async #transfer(peer: BrowserPeer | undefined, idle: boolean): Promise<void> {
    const old = this.store.getOwner()?.userId ?? "";
    const target = peer ? (this.peers.get(peer) as string) : "";
    let keys = "";
    const others = new Set(this.peers.keys());
    if (peer) {
      this.store.setOwner(target);
      const waiting = this.#waiting.get(peer);
      if (waiting) {
        keys =
          this.definition?.keystroke_queue === "replay" ? waiting.flushQueue(target) : waiting.getQueueDisplay(target);
        for (const queued of this.#waiting.keys()) if (this.peers.get(queued) === target) this.#waiting.delete(queued);
      }
      if (keys) others.delete(peer);
    } else this.store.clearOwner();
    this.#started = performance.now();
    this.#warned = false;
    this.#schedule();
    const frame = makeControlTransfer(old, target, idle ? "auto_idle" : "handover");
    await this.#tell(frame, others);
    if (peer && keys && this.#eligible(peer) && this.store.getOwner()?.userId === target)
      await peer.tell({ ...frame, queued_keys: keys });
  }
}
