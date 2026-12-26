//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Files and directories that only this process's user can have written. */

import { randomUUID } from "node:crypto";
import { chmodSync, constants, lstatSync, mkdirSync, type Stats } from "node:fs";
import { type FileHandle, open, rename, rm } from "node:fs/promises";
import { join } from "node:path";
import { MAX_RECORD_BYTES, RecordError } from "./record.ts";

/** How the name of a file begins that is still being written. */
export const TEMPORARY_PREFIX = ".tmp-";

const CHUNK_BYTES = 256 * 1024;

/** The name of a system error, such as `ENOENT`, or what it says without one. */
export function errnoName(error: unknown): string {
  const { code, message } = error as NodeJS.ErrnoException;
  return code ?? message;
}

/** Without a user to compare with, as on Windows, nothing is private and all is refused. */
function isOurs(stats: Stats): boolean {
  return stats.uid === process.geteuid?.();
}

function refuse(isRefused: boolean, why: string): void {
  if (isRefused) {
    throw new RecordError(why);
  }
}

async function orRefuse<T>(what: string, work: Promise<T>): Promise<T> {
  try {
    return await work;
  } catch (error) {
    throw new RecordError(`cannot ${what}: ${errnoName(error)}`);
  }
}

async function contentOf(file: FileHandle): Promise<Uint8Array> {
  const stats = await orRefuse("stat", file.stat());
  refuse(!stats.isFile(), "not a regular file");
  refuse(!isOurs(stats), "owned by another user");
  refuse(stats.size > MAX_RECORD_BYTES, "too large");
  const chunks: Buffer[] = [];
  let length = 0;
  for (;;) {
    const { buffer, bytesRead } = await orRefuse("read", file.read(Buffer.alloc(CHUNK_BYTES), 0, CHUNK_BYTES));
    if (bytesRead === 0) {
      return Buffer.concat(chunks);
    }
    chunks.push(buffer.subarray(0, bytesRead));
    length += bytesRead;
    // It can have grown since.
    refuse(length > MAX_RECORD_BYTES, "too large");
  }
}

/**
 * What is in a regular file of this process's user.
 *
 * Judged once it is open, so that nothing can be put in its place meanwhile.
 * No link is followed, and no writer waited for if it is a pipe.
 *
 * @throws {RecordError} When it is not that.
 */
export async function readPrivateFile(path: string): Promise<Uint8Array> {
  const flags = constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK;
  const file = await orRefuse("open", open(path, flags));
  try {
    return await contentOf(file);
  } finally {
    await file.close();
  }
}

/** Replace `directory/name` as a whole: a failure or a crash leaves the old file. */
export async function writePrivateFile(directory: string, name: string, content: Uint8Array): Promise<void> {
  const temporary = join(directory, `${TEMPORARY_PREFIX}${randomUUID()}`);
  const file = await open(temporary, "wx", 0o600);
  try {
    try {
      await file.writeFile(content);
      await file.sync();
    } finally {
      await file.close();
    }
    await rename(temporary, join(directory, name));
  } catch (error) {
    await rm(temporary, { force: true });
    throw error;
  }
  await syncDirectory(directory).catch(() => undefined);
}

/** Make a rename last. Not every file system can. */
async function syncDirectory(path: string): Promise<void> {
  const directory = await open(path, constants.O_RDONLY);
  await directory.sync().finally(() => directory.close());
}

/**
 * Whether there is a directory of this process's user that nobody else may use.
 *
 * @returns False when there is nothing.
 * @throws {RecordError} When there is something else.
 */
export function isPrivateDirectory(path: string): boolean {
  let stats: Stats;
  try {
    stats = lstatSync(path);
  } catch (error) {
    const why = errnoName(error);
    refuse(why !== "ENOENT", `cannot stat: ${why}`);
    return false;
  }
  refuse(!(stats.isDirectory() && isOurs(stats)), "not a directory this user owns");
  const mode = stats.mode & 0o7777;
  refuse(mode !== 0o700, `mode ${mode.toString(8).padStart(4, "0")}, not 0700`);
  return true;
}

/**
 * Make a directory that is private, or be content with the one there.
 *
 * @throws {RecordError} When the one there is not private.
 * @throws {Error} When none can be made.
 */
export function makePrivateDirectory(path: string): void {
  try {
    mkdirSync(path, { mode: 0o700 });
    // The umask may have taken bits away.
    chmodSync(path, 0o700);
  } catch (error) {
    if (errnoName(error) !== "EEXIST") {
      throw error;
    }
  }
  try {
    refuse(!isPrivateDirectory(path), "cannot stat: ENOENT");
  } catch (error) {
    throw new RecordError(`${path}: ${(error as Error).message}`);
  }
}
