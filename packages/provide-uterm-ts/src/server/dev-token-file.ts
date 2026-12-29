//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where a person finds the token of `auth.mode = "dev_token"`.
 *
 * Port of the file half of the Python module `provide.uterm.server.dev_idp`.
 */

import { homedir } from "node:os";
import { join } from "node:path";

/** The variable that puts the file somewhere else. */
export const DEV_TOKEN_PATH_ENV = "UTERM_DEV_TOKEN_PATH";

/** The file: what the environment says, or the one in the user's cache. */
export function devTokenPath(env: Readonly<Record<string, string | undefined>>): string {
  return env[DEV_TOKEN_PATH_ENV] || join(homedir(), ".cache", "uterm", "dev_token");
}
