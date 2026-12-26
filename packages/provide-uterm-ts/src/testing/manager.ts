//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the tests of the manager share: a place on disk, and programs that are workers. */

import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { onTestFinished, vi } from "vitest";
import type { ManagerConfig } from "../manager/config.ts";

/** A directory that is gone when the test ends. */
export function scratch(): string {
  const directory = realpathSync(mkdtempSync(join(tmpdir(), "uterm-manager-")));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

/** The settings of a manager that keeps all it writes in `directory`, and what may be started from there. */
export function placedIn(directory: string): Partial<ManagerConfig> {
  return {
    port: 0,
    log_dir: join(directory, "logs"),
    timeseries_dir: join(directory, "metrics"),
    spawn_config_dir: join(directory, "configs"),
  };
}

/** Write the configuration `name` with `text`, and give its path. */
export function configIn(directory: string, name = "agent.yaml", text = "worker_type: default\n"): string {
  const path = join(directory, "configs", name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  return path;
}

/** The text of a file, once there is `wanted` in it. */
export function readOnce(path: string, wanted: RegExp | string): Promise<string> {
  return vi.waitFor(
    () => {
      const text = readFileSync(path, "utf8");
      if (typeof wanted === "string" ? !text.includes(wanted) : !wanted.test(text)) {
        throw new Error(`not yet in ${path}: ${wanted}`);
      }
      return text;
    },
    { timeout: 10_000, interval: 10 },
  );
}

/** Whether there is a process `pid`, or for a negative one a group. */
export function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

/** A worker that is `script`, with the path of its configuration and its id as `$1` and `$2`. */
export function shell(script: string) {
  return (_module: string, configPath: string, agentId: string) => [
    "/bin/sh",
    "-c",
    script,
    "worker",
    configPath,
    agentId,
  ];
}

/** A worker that has nothing to do for longer than any test takes. */
export const IDLE = shell("exec sleep 60");
