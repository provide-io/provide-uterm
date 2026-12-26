//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A Durable Object's surroundings, for tests that run without workerd.
 *
 * Storage is real SQLite in memory. {@link FakeContext.evict} does what an
 * eviction does: the storage, the alarm and the open sockets stay, and every
 * socket is a new object that knows only what was attached to it.
 */

import { DatabaseSync, type SQLInputValue } from "node:sqlite";
import type { DurableObjectContext, KeyPage, RuntimeSocket, SessionRegistryKV } from "../cloudflare/index.ts";
import { ControlFrameDecoder } from "../control-channel/index.ts";

/** The server's end of a socket, and what became of it. */
export class FakeSocket implements RuntimeSocket {
  readonly sent: string[];
  /** What was sent in bytes. */
  readonly bytes: Buffer[];
  readonly closed: Array<{ code: number | undefined; reason: string | undefined }>;
  /** Fail the next sends, as a socket whose other end is gone does. */
  broken = false;
  readyState = 1;
  #attachment: unknown;

  constructor(before?: FakeSocket) {
    this.sent = before?.sent ?? [];
    this.bytes = before?.bytes ?? [];
    this.closed = before?.closed ?? [];
    this.#attachment = before?.deserializeAttachment();
  }

  send(data: string | Uint8Array): void {
    if (this.broken || this.readyState !== 1) {
      throw new TypeError("Can't call WebSocket send() after close().");
    }
    if (typeof data === "string") {
      this.sent.push(data);
    } else {
      this.bytes.push(Buffer.from(data));
    }
  }

  close(code?: number, reason?: string): void {
    this.closed.push({ code, reason });
    this.readyState = 2;
  }

  serializeAttachment(attachment: unknown): void {
    this.#attachment = structuredClone(attachment);
  }

  deserializeAttachment(): unknown {
    return this.#attachment;
  }

  /** The frames sent so far, terminal text as `term`, and forget them. */
  take(): Array<Record<string, unknown>> {
    const decoder = new ControlFrameDecoder();
    return this.sent
      .splice(0)
      .flatMap((message) => decoder.feed(message))
      .map((chunk) => (chunk.kind === "control" ? chunk.control : { type: "term", data: chunk.data }));
  }

  /** The types of the frames sent so far, and forget them. */
  takeTypes(): unknown[] {
    return this.take().map((frame) => frame.type);
  }
}

/** Storage, sockets and an alarm. */
export class FakeContext implements DurableObjectContext {
  readonly id: { name?: string };
  readonly db: DatabaseSync;
  sockets: FakeSocket[] = [];
  /** When the object is to be woken, in milliseconds. */
  alarmAt: number | undefined;
  readonly #pending = new Set<Promise<unknown>>();
  readonly storage: DurableObjectContext["storage"];
  /** What the object put away under names. */
  readonly named: Map<string, unknown>;

  constructor(name?: string, before?: FakeContext) {
    this.id = name === undefined ? {} : { name };
    this.db = before?.db ?? new DatabaseSync(":memory:");
    this.alarmAt = before?.alarmAt;
    this.named = before?.named ?? new Map();
    this.storage = {
      sql: {
        exec: (query, ...bindings) => this.db.prepare(query).all(...(bindings as SQLInputValue[])),
      },
      get: async (key) => this.named.get(key),
      list: async () => new Map(this.named),
      getAlarm: async () => this.alarmAt ?? null,
      setAlarm: async (at) => {
        this.alarmAt = at;
      },
    };
  }

  acceptWebSocket(socket: RuntimeSocket): void {
    this.sockets.push(socket as FakeSocket);
  }

  getWebSockets(): RuntimeSocket[] {
    return [...this.sockets];
  }

  waitUntil(promise: Promise<unknown>): void {
    this.#pending.add(promise);
    void promise.finally(() => this.#pending.delete(promise));
  }

  /** Wait for whatever the object left running. */
  async settle(): Promise<void> {
    while (this.#pending.size > 0) {
      await Promise.all(this.#pending);
    }
  }

  /** What the next runtime is started with after this one was thrown away. */
  evict(): FakeContext {
    const next = new FakeContext(this.id.name, this);
    next.sockets = this.sockets.filter(({ readyState }) => readyState === 1).map((socket) => new FakeSocket(socket));
    return next;
  }

  /** How many rows a table has. */
  rows(table: string): number {
    return Number(this.db.prepare(`SELECT COUNT(*) AS n FROM ${table}`).get()?.n);
  }
}

/** A registry in memory. */
export class FakeRegistry implements SessionRegistryKV {
  readonly entries = new Map<string, string>();
  /** Fail whatever is asked. */
  broken = false;

  #check(): void {
    if (this.broken) {
      throw new Error("registry down");
    }
  }

  async get(key: string): Promise<string | null> {
    this.#check();
    return this.entries.get(key) ?? null;
  }

  async put(key: string, value: string): Promise<void> {
    this.#check();
    this.entries.set(key, value);
  }

  async delete(key: string): Promise<void> {
    this.#check();
    this.entries.delete(key);
  }

  async list({ prefix }: { prefix: string }): Promise<KeyPage> {
    this.#check();
    const names = [...this.entries.keys()].filter((name) => name.startsWith(prefix));
    return { keys: names.map((name) => ({ name })), list_complete: true };
  }

  /** A session's entry, or nothing. */
  session(workerId: string): Record<string, unknown> | undefined {
    const raw = this.entries.get(`session:${workerId}`);
    return raw === undefined ? undefined : (JSON.parse(raw) as Record<string, unknown>);
  }
}
