//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What of the sessions nobody uses any more the server clears away by itself. */

import { readdirSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { every } from "./background.ts";
import { type AppServices, type ServerFeature, settingsOf } from "./feature.ts";
import { disconnectWorker } from "./worker-presence.ts";

/** How often idle sessions are looked for, in seconds. */
const IDLE_SWEEP_INTERVAL_S = 60;

/** How often old sessions and recordings are looked for, in seconds. */
const RETENTION_SWEEP_INTERVAL_S = 300;

/** Do `clear` to each, and go on to the next when it fails with one. */
async function eachOf<T>(
  { hub }: AppServices,
  all: Iterable<T>,
  name: string,
  about: (one: T) => Record<string, unknown>,
  clear: (one: T) => unknown,
): Promise<void> {
  for (const one of all) {
    try {
      await clear(one);
      hub.logger.info(about(one), name);
    } catch (error) {
      hub.logger.error({ ...about(one), error: diagnosticCode(error) }, `${name}_error`);
    }
  }
}

/** Disconnect the workers nobody watches and from which nothing came for `session_idle_timeout_s`. */
export async function disconnectIdle(app: AppServices): Promise<void> {
  const timeoutS = app.config.session_idle_timeout_s as number;
  await eachOf(
    app,
    timeoutS > 0 ? app.hub.store.idleFor(timeoutS) : [],
    "session_idle_timeout",
    ({ workerId, idleS }) => ({ worker_id: workerId, idle_s: Math.trunc(idleS) }),
    ({ workerId }) => disconnectWorker(app.hub, workerId),
  );
}

/** Remove the sessions that have been stopped for `session_retention_s`. */
export async function removeStopped(app: AppServices): Promise<void> {
  const retentionS = app.config.session_retention_s as number;
  const now = app.clock();
  const old = app.registry.statuses().flatMap(({ session_id, lifecycle_state, stopped_at }) => {
    const ageS = lifecycle_state === "stopped" && stopped_at !== null ? now - stopped_at : Number.NaN;
    return retentionS > 0 && ageS >= retentionS ? [{ session_id, age_s: Math.trunc(ageS) }] : [];
  });
  await eachOf(
    app,
    old,
    "session_retention_sweep",
    (one) => one,
    ({ session_id }) => app.sessions.remove(session_id),
  );
}

/**
 * Which of `files`, the name of each with its age, retention has done with.
 *
 * The recording of a session that is alive is not among them, however long the
 * session has been silent: it is written on, and would be written into a file
 * that nobody can open any more.
 */
export function expiredRecordings(
  files: ReadonlyMap<string, number>,
  retentionS: number,
  alive: Iterable<string>,
): string[] {
  const kept = new Set([...alive].map((sessionId) => `${sessionId}.jsonl`));
  return [...files].flatMap(([name, ageS]) =>
    name.endsWith(".jsonl") && ageS >= retentionS && !kept.has(name) ? [name] : [],
  );
}

/** How long ago each file in `directory` was written to, in seconds. */
function agesIn(directory: string, now: number): Map<string, number> {
  const ages = new Map<string, number>();
  let names: string[];
  try {
    names = readdirSync(directory);
  } catch {
    // Nothing has been recorded.
    return ages;
  }
  for (const name of names) {
    const file = statSync(join(directory, name), { throwIfNoEntry: false });
    if (file !== undefined) {
      ages.set(name, now - file.mtimeMs / 1000);
    }
  }
  return ages;
}

/** Delete the recordings that are older than `recording.retention_s`, but for those still written. */
export async function deleteOldRecordings(app: AppServices): Promise<void> {
  const {
    directory,
    retention_s: retentionS,
    store_type: store,
  } = settingsOf<{ directory: string; retention_s: number; store_type: string }>(app, "recording");
  if (retentionS <= 0 || store !== "local") {
    return;
  }
  // "error" is alive too: the session is between two attempts to connect.
  const alive = app.registry.statuses().filter(({ lifecycle_state }) => lifecycle_state !== "stopped");
  const ages = agesIn(directory, app.clock());
  const expired = expiredRecordings(
    ages,
    retentionS,
    alive.map(({ session_id }) => session_id),
  );
  await eachOf(
    app,
    expired,
    "recording_retention_sweep",
    (name) => ({ path: join(directory, name), age_s: Math.trunc(ages.get(name) as number) }),
    (name) => rmSync(join(directory, name), { force: true }),
  );
}

export const SESSION_SWEEPS: ServerFeature = {
  services: [
    every("idle_sessions", IDLE_SWEEP_INTERVAL_S, disconnectIdle),
    every("stopped_sessions", RETENTION_SWEEP_INTERVAL_S, removeStopped),
    every("old_recordings", RETENTION_SWEEP_INTERVAL_S, deleteOldRecordings),
  ],
};
