//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session is, in memory and in its Durable Object's SQLite.
 *
 * Port of the state half of
 * `provide.uterm.cloudflare.do.session_runtime.runtime` and `.io`, and of
 * `provide.uterm.cloudflare.do.persistence`.
 *
 * The runtime may be thrown away between any two events. Whatever changes is
 * therefore written as it changes, and read back by the next runtime: the
 * lease, the mode, the last screen, which worker is the current one, and that
 * the session was deleted.
 *
 * A lease counts on the monotonic clock here and is stored on the wall clock,
 * since the monotonic one starts again with every runtime.
 */

import { randomBytes } from "node:crypto";
import { HijackCoordinator } from "../bridge/coordinator.ts";
import type { HijackSession } from "../hub/index.ts";
import type { CloudflareConfig } from "./config.ts";
import { isDescribed, type SessionMeta } from "./registry.ts";
import type { SessionEntry } from "./session-entry.ts";
import { UNKNOWN_WORKER_ID } from "./session-fetch.ts";
import { isAShell } from "./session-id.ts";
import { wallToMono } from "./session-io.ts";
import { SqliteStateStore } from "./store.ts";
import { type DurableObjectContext, monotonicNow, wallAt, wallNow } from "./workerd.ts";

/** How input reaches a session. */
export type SessionInputMode = "hijack" | "open";

/** Whether the session's worker is there. */
export type LifecycleState = "stopped" | "running" | "error" | "deleted";

/** What the last screen was. */
export type Snapshot = Record<string, unknown>;

/** Where the store keeps when the tokens of the tunnel were changed. */
export const CREDENTIALS_AT = "_credentials_at";

/** The latest moment that an alarm is set to, far in the future: the runtime counts no further than to 2262. */
const LAST_ALARM_MS = Date.UTC(2200, 0);

/** How many random bytes name an incarnation, a socket and a worker's generation. */
const ID_ENTROPY_BYTES = 18;

/** A name nobody can guess, safe in a URL. */
export function randomId(bytes = ID_ENTROPY_BYTES): string {
  return randomBytes(bytes).toString("base64url");
}

/** What a session is as long as nobody said: an admin's only, for it has no visibility. */
function defaultMeta(workerId: string): SessionMeta {
  return {
    display_name: workerId,
    connector_type: "unknown",
    created_at: 0,
    tags: [],
    owner: null,
    tenant_id: null,
  };
}

/** One session, and the storage it outlives its runtime in. */
export class SessionState {
  readonly store: SqliteStateStore;
  readonly hijack = new HijackCoordinator();
  /** Tells one runtime of this session from the next. */
  readonly incarnation = randomId();
  readonly #ctx: DurableObjectContext;

  workerId = UNKNOWN_WORKER_ID;
  meta: SessionMeta = defaultMeta(UNKNOWN_WORKER_ID);
  lifecycle: LifecycleState = "stopped";
  /** How many runtimes this session has had. Zero until this one is counted. */
  activationSeq = 0;
  /** When the tokens of its tunnel were changed last, in seconds since the epoch. */
  credentialsAt = 0;
  #metaStored = false;
  #inputMode: SessionInputMode | undefined;
  /** What the worker last made of the screen. */
  analysis: string | undefined;
  #snapshot: Snapshot | undefined;
  /** What was typed of a line in the session's own shell when its screen was put away last, unless something went on. */
  typed: string | undefined;
  #workerGeneration: string | undefined;
  #alarm: Promise<void> = Promise.resolve();

  constructor(ctx: DurableObjectContext, config: CloudflareConfig) {
    this.#ctx = ctx;
    const sql = ctx.storage.sql;
    if (sql === undefined) {
      throw new Error("Durable Object sqlite storage is required");
    }
    this.store = new SqliteStateStore((query, ...bindings) => sql.exec(query, ...bindings), {
      maxEventsPerWorker: config.limits.max_events_per_worker,
    });
    this.store.migrate();
    const workerId = ctx.id.name ?? this.store.storedWorkerId();
    if (workerId !== undefined) {
      this.name(workerId);
    }
  }

  /** Learn which session this is, unless that is known, and what was put away of it. */
  name(workerId: string): void {
    if (this.workerId !== UNKNOWN_WORKER_ID) {
      return;
    }
    this.workerId = workerId;
    this.meta = defaultMeta(workerId);
    const meta = this.store.loadSessionMeta(workerId);
    if (meta !== undefined) {
      this.meta = meta as SessionMeta;
      this.#metaStored = true;
    }
    this.credentialsAt = Number(this.store.loadTunnelInviteState(workerId)?.[CREDENTIALS_AT] ?? 0);
    const row = this.store.loadSession(workerId);
    if (row === undefined) {
      return;
    }
    if (typeof row.deleted_at === "number") {
      // The Python Worker once left the rest where it was.
      this.store.erase(workerId, row.deleted_at);
      this.lifecycle = "deleted";
      return;
    }
    // A snapshot alone can create a row with SQLite's default mode.
    if (!this.awaitingShellDescription) {
      this.#inputMode = row.input_mode === "open" ? "open" : "hijack";
    }
    if (typeof row.last_snapshot === "object" && row.last_snapshot !== null) {
      const { typed, ...snapshot } = row.last_snapshot as Snapshot & { typed?: unknown };
      this.#snapshot = snapshot;
      this.typed = typeof typed === "string" ? typed : undefined;
    }
    if (typeof row.worker_generation === "string") {
      this.#workerGeneration = row.worker_generation;
    }
    if (typeof row.hijack_id === "string" && typeof row.owner === "string") {
      this.hijack.restore({
        hijackId: row.hijack_id,
        owner: row.owner,
        leaseExpiresAt: wallToMono(Number(row.lease_expires_at), wallNow(), monotonicNow()),
        acquiredBy: typeof row.acquired_by === "string" ? row.acquired_by : undefined,
      });
    }
  }

  /** Whether somebody deleted the session. */
  get deleted(): boolean {
    return this.lifecycle === "deleted";
  }

  /**
   * Count this runtime, and put away what the session is, once.
   *
   * Not on being started: whoever is turned away leaves nothing behind, and
   * neither does whoever deletes it.
   */
  activate(): void {
    if (this.deleted) {
      return;
    }
    if (this.activationSeq === 0) {
      this.activationSeq = this.store.recordRuntimeActivation(this.workerId, this.incarnation).activation_seq;
    }
    // Keep a shell's initial mode alongside its metadata. Later registry
    // snapshots must never override a change stored in this object.
    if (this.#inputMode === undefined && isAShell(this.workerId) && !this.awaitingShellDescription) {
      this.inputMode = this.#initialShellMode();
    }
    if (this.described && !this.#metaStored) {
      this.learn(this.meta);
    }
  }

  /**
   * Take over what the registry says the session is, unless that is known.
   *
   * As long as nobody said, it is an admin's only. That is not put away, and
   * the registry is asked again: it shows a new session late.
   */
  describe({ meta: said }: Pick<SessionEntry, "meta">): void {
    if (this.described || said === undefined) {
      return;
    }
    this.meta = {
      input_mode: said.input_mode,
      display_name: said.display_name || this.workerId,
      connector_type: said.connector_type || "unknown",
      created_at: said.created_at || wallNow(),
      tags: said.tags || [],
      visibility: said.visibility as string,
      owner: said.owner ?? null,
      tenant_id: said.tenant_id ?? null,
    };
  }

  /** Put away what the session is, from then on whatever the registry says. */
  learn(meta: SessionMeta): void {
    this.meta = meta;
    this.store.saveSessionMeta(this.workerId, meta);
    this.#metaStored = true;
  }

  /** Whether what the session is was ever said, and is not just assumed. */
  get described(): boolean {
    return isDescribed(this.meta);
  }

  /** A generated shell can be reached before its creation is visible in KV. */
  get awaitingShellDescription(): boolean {
    return !this.described && /^ushell-[a-f0-9]{12}$/.test(this.workerId);
  }

  #initialShellMode(): SessionInputMode {
    return this.awaitingShellDescription || this.meta.input_mode === "hijack" ? "hijack" : "open";
  }

  get inputMode(): SessionInputMode {
    return this.#inputMode ?? (isAShell(this.workerId) ? this.#initialShellMode() : "hijack");
  }

  set inputMode(mode: SessionInputMode) {
    this.#inputMode = mode;
    this.store.saveInputMode(this.workerId, mode);
  }

  /** The last screen, for whoever arrives next. */
  get snapshot(): Snapshot | undefined {
    return this.#snapshot;
  }

  set snapshot(snapshot: Snapshot | undefined) {
    this.#snapshot = snapshot;
    this.store.saveSnapshot(this.workerId, snapshot ?? null);
  }

  /**
   * Take what a tunnel or a shell shows for the last screen, for as long as this runtime lasts.
   *
   * It is put together anew with every piece, which is too often to store it.
   */
  showing(snapshot: Snapshot | undefined): void {
    this.#snapshot = snapshot;
  }

  /** Put away the screen of the session's own shell, and what is `typed` there of a line. */
  putAway(snapshot: Snapshot, typed: string | undefined): void {
    this.store.saveSnapshot(this.workerId, { ...snapshot, typed: typed ?? null });
  }

  /** An alarm can belong to an earlier agent. Save the current deadline alongside invite state. */
  get tunnelDue(): number | undefined {
    const due = this.store.loadTunnelInviteState(this.workerId)?._tunnel_due;
    return typeof due === "number" ? due : undefined;
  }

  set tunnelDue(due: number | undefined) {
    const kept = this.store.loadTunnelInviteState(this.workerId);
    if (due !== undefined || kept?._tunnel_due !== undefined) {
      this.store.saveTunnelInviteState(this.workerId, { ...kept, _tunnel_due: due });
    }
    if (due !== undefined) this.wakeAt(due);
  }

  /** End the session. What is left of it says that it was deleted. */
  markDeleted(): void {
    this.lifecycle = "deleted";
    this.store.erase(this.workerId);
    this.#clear();
  }

  /** Forget the session. Another is about to have its id. */
  forget(): void {
    this.lifecycle = "stopped";
    this.store.forget();
    this.meta = defaultMeta(this.workerId);
    this.credentialsAt = 0;
    this.#inputMode = undefined;
    this.#clear();
  }

  #clear(): void {
    this.analysis = undefined;
    this.#snapshot = undefined;
    this.#workerGeneration = undefined;
    const lease = this.hijack.session;
    if (lease !== undefined) {
      this.hijack.release(lease.hijackId);
    }
  }

  /** Which worker is listened to. Every other one is turned away. */
  get workerGeneration(): string | undefined {
    return this.#workerGeneration;
  }

  set workerGeneration(generation: string | undefined) {
    this.#workerGeneration = generation;
    this.store.saveWorkerGeneration(this.workerId, generation ?? null);
  }

  /** Put a lease away, and see to it that its end is noticed. */
  persistLease(session: HijackSession): void {
    const expiresAt = wallAt(session.leaseExpiresAt);
    this.store.saveLease({
      workerId: this.workerId,
      hijackId: session.hijackId,
      owner: session.owner,
      leaseExpiresAt: expiresAt,
      acquiredBy: session.acquiredBy ?? null,
    });
    this.wakeAt(expiresAt);
  }

  /** Forget the lease that was put away. */
  clearLease(): void {
    this.store.clearLease(this.workerId);
  }

  /**
   * Have the object woken by then, in seconds since the epoch.
   *
   * There is one alarm for everything that has to be seen to, so it is only
   * ever moved forward. Whoever is woken too early asks again.
   */
  wakeAt(wallSeconds: number): void {
    const at = Math.min(Math.trunc(wallSeconds * 1000), LAST_ALARM_MS);
    this.#alarm = this.#alarm.then(async () => {
      const set = await this.#ctx.storage.getAlarm();
      if (set === null || at < set) {
        await this.#ctx.storage.setAlarm(at);
      }
    });
    this.#ctx.waitUntil(this.#alarm);
  }
}
