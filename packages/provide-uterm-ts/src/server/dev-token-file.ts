//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where a person finds the token of `auth.mode = "dev_token"`.
 *
 * Port of the file half of the Python module `provide.uterm.server.dev_idp`.
 */

import { randomUUID } from "node:crypto";
import { mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

/** The variable that puts the file somewhere else. */
export const DEV_TOKEN_PATH_ENV = "UTERM_DEV_TOKEN_PATH";

/** The file: what the environment says, or the one in the user's cache. */
export function devTokenPath(env: Readonly<Record<string, string | undefined>>): string {
  return env[DEV_TOKEN_PATH_ENV] || join(homedir(), ".cache", "uterm", "dev_token");
}

/**
 * Leave `token` in `path`, for nobody but the user to read.
 *
 * Written beside it and moved there: what was at `path` before, a link say or
 * a file others may read, is replaced and not written through.
 */
export function writeDevToken(path: string, token: string): void {
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  const fresh = `${path}.${randomUUID()}`;
  try {
    writeFileSync(fresh, token, { mode: 0o600, flag: "wx" });
    renameSync(fresh, path);
  } catch (error) {
    rmSync(fresh, { force: true });
    throw error;
  }
}
