//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Takes captured sessions up again when the server starts.
 *
 * Port of `build_capture_state` and `restore_capture_sessions` in
 * `provide.uterm.server.capture_state`.
 */

import { dirname } from "node:path";
import {
  CaptureStateStore,
  errnoName,
  isLoginAlive,
  makePrivateDirectory,
  RecordError,
} from "../capturestate/index.ts";
import { isBelow, realPath } from "../file-io/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { every } from "./background.ts";
import { type AppServices, type ServerFeature, type Stop, settingsOf } from "./feature.ts";

/** How often previous sessions past their days are removed, besides at the start. */
export const PRUNE_INTERVAL_S = 3600;

/** `[session_persistence]`. */
export interface PersistenceSettings {
  persist_capture: boolean;
  previous_keep_days: number;
  previous_scrollback_lines: number;
  state_dir: string | null;
}

/**
 * The store that a configuration asks for, or nothing.
 *
 * @throws {Error} When its directory is not private and cannot be made so.
 */
export function captureStateStore(
  settings: PersistenceSettings,
  now: () => number,
  logger?: Logger,
): CaptureStateStore | undefined {
  if (!settings.persist_capture && settings.previous_keep_days === 0) {
    return undefined;
  }
  // The schema has seen to it that there is one.
  const directory = settings.state_dir as string;
  try {
    makePrivateDirectory(directory);
  } catch (error) {
    const why = error instanceof RecordError ? error.message : `${directory}: cannot create: ${errnoName(error)}`;
    throw new Error(`session_persistence.state_dir ${why}`);
  }
  return new CaptureStateStore({
    directory,
    persist: settings.persist_capture,
    keepDays: settings.previous_keep_days,
    scrollbackLines: settings.previous_scrollback_lines,
    now,
    logger,
  });
}

/** As much of `[pam]` as says where capture sockets may be. */
export interface CaptureSocketSettings {
  capture_socket_dir: string | null;
  notify_socket: string | null;
}

/** The directory that capture sockets are confined to: the configured one, or that of the notify socket. */
export function captureDirectory({ capture_socket_dir: own, notify_socket: notify }: CaptureSocketSettings) {
  return own || (notify ? dirname(notify) : undefined);
}

/** Whether a capture socket lies where they are confined to. Without such a directory it may be anywhere. */
export function isCaptureSocketAllowed(socketPath: string, settings: CaptureSocketSettings, logger: Logger): boolean {
  const directory = captureDirectory(settings);
  if (directory === undefined) {
    return true;
  }
  const real = realPath(socketPath);
  const trusted = realPath(directory);
  if (real !== undefined && trusted !== undefined && isBelow(real, trusted)) {
    return true;
  }
  logger.warn({ socket: socketPath, directory }, "pam_capture_socket_confined");
  return false;
}

/**
 * Take up every session whose login still runs, and end the others.
 *
 * A file is trusted no further than a request: its socket has to be where they
 * are confined to, and its login the same process as before.
 */
export async function restoreCaptureSessions(
  {
    captureState,
    config,
    hub: { logger },
    sessions,
  }: Pick<AppServices, "captureState" | "config" | "hub" | "sessions">,
  isAlive: (sessionId: string) => boolean = isLoginAlive,
): Promise<void> {
  if (captureState === undefined) {
    return;
  }
  await captureState.loadPrevious();
  for (const record of captureState.persists ? await captureState.loadLive() : []) {
    const { session_id: sessionId, connector_config: connector } = record.definition;
    const socketPath = String(connector.socket_path ?? "");
    if (!isCaptureSocketAllowed(socketPath, config.pam as CaptureSocketSettings, logger)) {
      logger.warn({ session_id: sessionId, reason: "socket_not_confined" }, "capture_state_restore_refused");
      await captureState.endRecord(record);
    } else if (!isAlive(sessionId)) {
      logger.info({ session_id: sessionId }, "capture_state_login_gone");
      await captureState.endRecord(record);
    } else if (sessions.adopt(record)) {
      logger.info({ session_id: sessionId }, "capture_state_restored");
    }
  }
}

async function restore(app: AppServices): Promise<Stop> {
  await restoreCaptureSessions(app);
  return async () => undefined;
}

export const CAPTURE_STATE: ServerFeature = {
  services: [
    restore,
    (app) =>
      settingsOf<PersistenceSettings>(app, "session_persistence").previous_keep_days > 0
        ? every("previous_sessions", PRUNE_INTERVAL_S, async ({ captureState }) => captureState?.prune())(app)
        : async () => undefined,
  ],
};
