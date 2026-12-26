//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What this package uses of the Cloudflare Workers runtime.
 *
 * Declared here in the shape it is used in, so that everything but the two
 * calls only workerd has runs under Node in the tests.
 */

import type { RegistryEnv } from "./registry.ts";

/** One end of a WebSocket that a Durable Object accepted. */
export interface RuntimeSocket {
  /** Absent from a socket that cannot say; 1 is open. */
  readonly readyState?: number;
  send(data: string | Uint8Array): void;
  close(code?: number, reason?: string): void;
  serializeAttachment(attachment: unknown): void;
  deserializeAttachment(): unknown;
}

/** A row, by column. */
type Row = Record<string, unknown>;

/** What an object's storage holds under names, beside its tables. */
export interface NamedValues {
  get(key: string): Promise<unknown>;
  list(): Promise<Map<string, unknown>>;
}

/** What a Durable Object is handed when it is started. */
export interface DurableObjectContext {
  id: { readonly name?: string | undefined };
  storage: NamedValues & {
    /** Absent from a class that was not migrated to SQLite. */
    sql?: { exec(query: string, ...bindings: unknown[]): Iterable<Row> };
    getAlarm(): Promise<number | null>;
    setAlarm(scheduledTime: number): Promise<void>;
  };
  acceptWebSocket(socket: RuntimeSocket): void;
  getWebSockets(): RuntimeSocket[];
  waitUntil(promise: Promise<unknown>): void;
}

/** The Durable Objects of one class. */
export interface DurableObjectNamespace {
  idFromName(name: string): unknown;
  get(id: unknown): { fetch(request: Request): Promise<Response> };
}

/** What a deployment binds, and its settings, which `configFromEnv` reads. */
export interface WorkerEnv extends RegistryEnv {
  [setting: string]: unknown;
  SESSION_RUNTIME?: DurableObjectNamespace;
  /** The files of the frontend's build. */
  ASSETS?: { fetch(request: Request): Promise<Response> };
  /** What webhooks' secrets are put away under, in base64: 32 bytes. */
  WEBHOOK_SECRET_KEY?: unknown;
}

/** Seconds since the epoch. */
export function wallNow(): number {
  return Date.now() / 1000;
}

/** Seconds on the clock that does not jump, which is what leases count on. */
export function monotonicNow(): number {
  return performance.now() / 1000;
}

/** When it will be that time on the other clock, in seconds since the epoch. */
export function wallAt(monotonic: number): number {
  return monotonic + (wallNow() - monotonicNow());
}

/** Wait, while the object goes on with whatever else there is. */
export async function sleep(ms: number): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Look every so often whether something is so, until it is or it takes too long.
 *
 * @returns Whether it is.
 */
export async function pollUntil(isSo: () => boolean, timeoutMs: number, pollMs: number): Promise<boolean> {
  const until = monotonicNow() + timeoutMs / 1000;
  while (!isSo()) {
    if (monotonicNow() >= until) {
      return false;
    }
    await sleep(pollMs);
  }
  return true;
}
