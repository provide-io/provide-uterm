//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { expect, it, onTestFinished } from "vitest";
import { loadSpec } from "../testing/golden.ts";

const cases = loadSpec<{ log_levels: { value: string; level: string }[]; invalid_log_levels: (string | null)[] }>(
  "manager_log_levels.json",
);

// Resolve the normal shutdown listener in this child as soon as it is registered.
function launch(level: string, ...args: string[]) {
  const cwd = mkdtempSync(join(tmpdir(), "manager-logs-"));
  onTestFinished(() => rmSync(cwd, { recursive: true, force: true }));
  const entry = pathToFileURL(resolve("bin/uterm-ts.mjs")).href;
  const program = `process.argv.splice(1,0,"uterm-ts");
   process.on("newListener", name => {
     if (name === "SIGINT") setImmediate(() => process.emit("SIGINT"));
   });
   await import(${JSON.stringify(entry)});`;
  const result = spawnSync(
    process.execPath,
    ["--input-type=module", "-e", program, "--", "manager", "--port", "0", ...args],
    {
      cwd,
      encoding: "utf8",
      timeout: 15000,
      env: {
        HOME: cwd,
        XDG_CONFIG_HOME: cwd,
        XDG_CACHE_HOME: cwd,
        UTERM_DEV_TOKEN_PATH: join(cwd, "token"),
        PROVIDE_LOG_LEVEL: level,
      },
    },
  );
  expect(result.error).toBeUndefined();
  return result;
}

it.each(cases.log_levels)("filters standalone diagnostics at $value", ({ value, level }) => {
  const show = ["TRACE", "DEBUG", "INFO"].includes(level);
  const child = launch(show ? "ERROR" : "INFO", "--log-level", value);
  expect(child.status, child.stderr).toBe(0);
  expect(child.stderr).toContain("uterm manager listening on");
  expect((child.stdout + child.stderr).includes("swarm_manager_starting")).toBe(show);
});
it.each(cases.invalid_log_levels)("rejects %s before startup", (value) => {
  const child = launch("INFO", "--log-level", ...(value === null ? [] : [value]));
  expect(child.status).toBe(2);
  expect(child.stderr).toContain("--log-level");
  expect(child.stderr).not.toContain("uterm manager listening on");
});
it.each(["INFO", "ERROR"])("uses the SDK default %s without the flag", (level) => {
  const child = launch(level);
  expect(child.status, child.stderr).toBe(0);
  expect((child.stdout + child.stderr).includes("swarm_manager_starting")).toBe(level === "INFO");
});
