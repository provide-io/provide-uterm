//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * File I/O helpers for loading BBS screen files and colour palettes, and for
 * opening capture sinks safely.
 *
 * Port of the Python module `provide.uterm.file_io` and the Go package
 * `fileio`.
 */

import { isUtf8 } from "node:buffer";
import { randomUUID } from "node:crypto";
import {
  chmodSync,
  closeSync,
  constants,
  fchmodSync,
  fstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { dirname } from "node:path";
import { DEFAULT_PALETTE } from "../ansi/index.ts";
import { pyJsonLoads } from "../pycompat/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";

/** Permission options for the secure-open helpers. */
export interface SecureCreateOptions {
  /** File mode. Defaults to owner read/write only. */
  mode?: number;
  /** Parent directory mode. Defaults to owner-only. */
  dirMode?: number;
}

/**
 * Create `directory` and its parents, then re-apply `mode`.
 *
 * `mkdir`'s mode argument only takes effect when it actually creates the
 * directory, so a pre-existing group-readable recordings directory would keep
 * its bits and leave session filenames enumerable by other local users. The
 * explicit `chmod` afterwards enforces the mode either way.
 */
function ensureOwnerOnlyDir(directory: string, mode: number): void {
  mkdirSync(directory, { mode, recursive: true });
  chmodSync(directory, mode);
}

/**
 * Open `path` for append with owner-only permissions, refusing to follow a
 * symlink.
 *
 * Creating the file through `open` with the mode set avoids the window an
 * `open`-then-`chmod` pair leaves, during which the file is briefly readable
 * by others. `O_NOFOLLOW` means a symlink planted at the target path fails
 * the open rather than redirecting the write, and the regular-file check
 * rejects a FIFO or device planted there instead. `O_NONBLOCK` keeps the open
 * of a FIFO with no reader from waiting for one: it fails with `ENXIO`. It has
 * no effect on a regular file.
 *
 * @returns An open file descriptor. The caller owns closing it.
 */
export function secureCreate(path: string, options: SecureCreateOptions = {}): number {
  const mode = options.mode ?? 0o600;
  const dirMode = options.dirMode ?? 0o700;
  ensureOwnerOnlyDir(dirname(path), dirMode);
  const flags =
    constants.O_WRONLY | constants.O_CREAT | constants.O_APPEND | constants.O_NOFOLLOW | constants.O_NONBLOCK;
  const fd = openSync(path, flags, mode);
  try {
    if (!fstatSync(fd).isFile()) {
      throw new Error(`Refusing to open non-regular recording sink: ${path}`);
    }
    // Re-apply the mode: it only takes effect on creation, so a file that
    // already existed keeps whatever bits it had.
    fchmodSync(fd, mode);
  } catch (error) {
    closeSync(fd);
    throw error;
  }
  return fd;
}

/**
 * Have `path` hold `text`, for nobody but the user to read.
 *
 * Written beside it and moved there: nobody reads half of it, and what was at
 * `path` before, a link say or a file others may read, is replaced and not
 * written through.
 */
export function replacePrivateFile(path: string, text: string): void {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const fresh = `${path}.${randomUUID()}`;
  try {
    writeFileSync(fresh, text, { mode: 0o600, flag: "wx" });
    renameSync(fresh, path);
  } catch (error) {
    rmSync(fresh, { force: true });
    throw error;
  }
}

/**
 * Have nobody but its owner read the file at `path`, if there is one: it may be from before it was looked after.
 *
 * One of another user stays as it is, and the log says so.
 */
export function keepPrivate(path: string, logger: Logger = getLogger("provide.uterm.file_io")): void {
  const mode = statSync(path, { throwIfNoEntry: false })?.mode;
  if (mode !== undefined && (mode & 0o077) !== 0) {
    try {
      chmodSync(path, 0o600);
    } catch (error) {
      logger.warn({ path, error: diagnosticCode(error) }, "others_may_use_private_file");
    }
  }
}

/** An append-only text sink. */
export interface AppendHandle {
  /** Append `text` as UTF-8. */
  writeSync(text: string): void;
  /** Close the underlying descriptor. */
  close(): void;
}

/** Open `path` for UTF-8 append using {@link secureCreate}. */
export function secureOpenAppend(path: string, options: SecureCreateOptions = {}): AppendHandle {
  const fd = secureCreate(path, options);
  return {
    writeSync(text: string): void {
      writeSync(fd, Buffer.from(text, "utf-8"));
    },
    close(): void {
      closeSync(fd);
    },
  };
}

/**
 * Load a `.ans` file (BBS ANSI art).
 *
 * Defaults to latin-1, the standard encoding for BBS ANSI art, which maps
 * every byte to a code point so nothing is lost.
 */
export function loadAns(path: string, encoding: BufferEncoding = "latin1"): string {
  return readFileSync(path).toString(encoding);
}

/**
 * Load a plain text file, UTF-8 by default, with universal newlines: `\r\n`
 * and `\r` become `\n`, as CPython's `Path.read_text` does.
 *
 * @throws {Error} On invalid UTF-8, where Node would substitute U+FFFD.
 */
export function loadTxt(path: string, encoding: BufferEncoding = "utf-8"): string {
  const raw = readFileSync(path);
  if ((encoding === "utf-8" || encoding === "utf8") && !isUtf8(raw)) {
    throw new Error(`text file is not valid UTF-8: ${path}`);
  }
  return raw.toString(encoding).replace(/\r\n?/g, "\n");
}

/**
 * Load a JSON 256-colour palette: a list of exactly 16 integers in 0..255.
 *
 * @param path Palette file, or `null` for a copy of the default palette.
 * @throws {Error} If the file is not a list of exactly 16 in-range integers.
 */
export function loadPalette(path: string | null): number[] {
  if (path === null) {
    return [...DEFAULT_PALETTE];
  }
  const data: unknown = pyJsonLoads(loadTxt(path));
  if (!Array.isArray(data) || data.length !== 16) {
    throw new Error("palette map must be a JSON list of 16 integers");
  }
  const out: number[] = [];
  for (const value of data) {
    // Python's bool is an int, so the reference takes one; stored as the
    // number it equals, since these go into escape sequences.
    const entry = typeof value === "boolean" ? Number(value) : value;
    // `pyJsonLoads` leaves a plain number only for an int or a fraction, so
    // 1.0 is refused here as the float it is.
    if (typeof entry !== "number" || !Number.isInteger(entry) || entry < 0 || entry > 255) {
      throw new Error("palette map values must be integers in 0..255");
    }
    out.push(entry);
  }
  return out;
}
