//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * node-pty, ready to start a terminal.
 *
 * On macOS it starts every program through one of its own, `spawn-helper`,
 * which is not executable as npm unpacks it. An install script puts that right,
 * and npm does not run those of others unless it is told to. Every terminal
 * then fails with `posix_spawnp failed`, which says nothing about the cause.
 */

import { accessSync, chmodSync, constants, existsSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";

/** Where node-pty looks for its programs, in its order. */
const PLACES = ["build/Release", "build/Debug", `prebuilds/${process.platform}-${process.arch}`];

/** The helper of the node-pty below `root`. Only macOS has one. */
export function helperOf(root: string): string | undefined {
  return PLACES.map((place) => join(root, place, "spawn-helper")).find((path) => existsSync(path));
}

/**
 * Let whoever may read `path` run it, unless it may be run already.
 *
 * @param uid Whose files are changed, and nobody else's.
 * @throws {Error} When it may not be run and cannot be changed. Says what to do.
 */
export function makeRunnable(path: string, uid = process.getuid?.(), change = chmodSync): void {
  try {
    accessSync(path, constants.X_OK);
    return;
  } catch {
    // Below.
  }
  const { mode, uid: owner } = statSync(path);
  try {
    if (owner === uid) {
      change(path, mode | ((mode & 0o444) >> 2));
      return;
    }
  } catch {
    // A file system that is read-only, say.
  }
  throw new Error(`no terminal can be started: this may not be run, and its owner has to say: chmod a+x '${path}'`);
}

/**
 * node-pty, once its helper may be run.
 *
 * Imported here rather than at module load: it is a native module, and a
 * machine without it should still be able to use everything else.
 */
export async function nodePty(
  root = dirname(createRequire(import.meta.url).resolve("node-pty/package.json")),
): Promise<typeof import("node-pty")> {
  const helper = helperOf(root);
  if (helper !== undefined) {
    makeRunnable(helper);
  }
  return import("node-pty");
}
