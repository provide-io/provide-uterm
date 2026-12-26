//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The logins that opened while the server was down.
 *
 * Port of `provide.uterm.server.capture_adopt`. Before it tells of a login,
 * `pam_uterm` leaves the event in `uterm-cap-<pid>.login` beside the capture
 * socket. Only root can have written such a record, and only one counts whose
 * process still runs. The directory has to be root's or the server's own. The
 * records stay: they are not this server's to remove.
 */

import { constants, type Stats } from "node:fs";
import { open, readdir } from "node:fs/promises";
import { join } from "node:path";
import { errnoName } from "../../capturestate/index.ts";
import { type PamEvent, parsePamEvent } from "../../pty/pam-events.ts";
import type { Logger } from "../../telemetry/index.ts";
import type { StartTicks } from "./logins.ts";

/** A record is a few hundred bytes. */
export const MAX_LOGIN_RECORD_BYTES = 16 * 1024;

const RECORD_NAME = /^uterm-cap-(\d+)\.login$/;
const WRITTEN_BY_ANYBODY = 0o002;
const WRITTEN_BY_OTHERS = 0o022;

/** Who may own what is on disk. Anybody else could have written it. */
export interface Owners {
  directory: readonly number[];
  record: number;
}

/** Those to trust in a server that runs as the user `own`: root, and for the directory itself too. */
export function trustedOwners(own: number | undefined): Owners {
  return { directory: own === undefined ? [0] : [0, own], record: 0 };
}

/** Why something is not trusted. */
class Refused extends Error {}

function refuse(isRefused: boolean, reason: string): void {
  if (isRefused) {
    throw new Refused(reason);
  }
}

function judge({ uid, mode }: Stats, owners: readonly number[], notWritable: number): void {
  refuse(!owners.includes(uid), "wrong_owner");
  refuse((mode & notWritable) !== 0, "writable");
}

/** The names in the directory, once it is known that nobody else controls it. Its group may write: producers are in it. */
async function namesIn(path: string, owners: Owners): Promise<string[]> {
  const directory = await open(path, constants.O_RDONLY | constants.O_DIRECTORY);
  try {
    judge(await directory.stat(), owners.directory, WRITTEN_BY_ANYBODY);
  } finally {
    await directory.close();
  }
  return (await readdir(path)).toSorted();
}

/** What a record holds, if its owner alone can have written it. */
async function contentOf(path: string, owner: number): Promise<Uint8Array> {
  // Judged once it is open, so that nothing can be put in its place meanwhile.
  // No link is followed, and no writer waited for if it is a pipe.
  const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stats = await file.stat();
    refuse(!stats.isFile(), "not_regular_file");
    judge(stats, [owner], WRITTEN_BY_OTHERS);
    // One byte more is enough to know, whatever size was promised.
    const { buffer, bytesRead } = await file.read(Buffer.alloc(MAX_LOGIN_RECORD_BYTES + 1), 0);
    refuse(bytesRead > MAX_LOGIN_RECORD_BYTES, "too_large");
    return buffer.subarray(0, bytesRead);
  } finally {
    await file.close();
  }
}

/** The login of the record of `pid`, or nothing when it has ended. */
function loginIn(record: Uint8Array, directory: string, pid: number, startTicks: StartTicks): PamEvent | undefined {
  const event = parsePamEvent(record);
  if (event === undefined) {
    throw new Refused("bad_json");
  }
  refuse(event.event !== "open" || event.mode !== "capture", "wrong_event");
  refuse(event.pid !== pid, "pid_mismatch");
  refuse(event.captureSocket !== join(directory, `uterm-cap-${pid}.sock`), "socket_mismatch");
  // Without the start in it there is no telling whether that is still the process.
  return event.startTicks !== undefined && startTicks(pid) === event.startTicks ? event : undefined;
}

const reasonOf = (error: unknown) =>
  error instanceof Refused ? error.message : `read_failed ${errnoName(error as NodeJS.ErrnoException)}`;

/** The logins recorded in `directory` that are still open. What is refused is logged and left alone. */
export async function recordedLogins(
  directory: string,
  owners: Owners,
  startTicks: StartTicks,
  logger: Logger,
): Promise<PamEvent[]> {
  let names: string[];
  try {
    names = await namesIn(directory, owners);
  } catch (error) {
    // Without a directory nobody has logged in yet.
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      logger.warn({ directory, reason: reasonOf(error) }, "pam_capture_adopt_skipped");
    }
    return [];
  }
  const logins: PamEvent[] = [];
  for (const name of names) {
    const pid = Number(RECORD_NAME.exec(name)?.[1] ?? Number.NaN);
    if (Number.isNaN(pid)) {
      continue;
    }
    const path = join(directory, name);
    try {
      const login = loginIn(await contentOf(path, owners.record), directory, pid, startTicks);
      if (login === undefined) {
        logger.debug({ path, reason: "login_ended" }, "pam_capture_adopt_skipped");
      } else {
        logins.push(login);
      }
    } catch (error) {
      logger.warn({ path, reason: reasonOf(error) }, "pam_capture_adopt_skipped");
    }
  }
  return logins;
}
