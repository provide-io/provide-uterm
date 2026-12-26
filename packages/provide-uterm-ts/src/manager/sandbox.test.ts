//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, onTestFinished } from "vitest";
import { ConfigPathRejectedError, checkedConfigPath } from "./sandbox.ts";

const OUTSIDE = "config_path is outside the spawn config dir";

/** A directory for configurations with one in it, beside a file that is none of them. */
function sandbox(): { root: string; configs: string } {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "uterm-sandbox-")));
  onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  const configs = join(root, "configs");
  mkdirSync(configs);
  writeFileSync(join(configs, "a.yaml"), "");
  writeFileSync(join(root, "secret.yaml"), "");
  return { root, configs };
}

/** What whoever asked is told. */
function refusalOf(path: string, directory: string): string {
  try {
    return checkedConfigPath(path, directory);
  } catch (error) {
    expect(error).toBeInstanceOf(ConfigPathRejectedError);
    return (error as ConfigPathRejectedError).publicMessage;
  }
}

describe("checkedConfigPath", () => {
  it("gives the real path of what is in the directory", () => {
    const { root, configs } = sandbox();
    symlinkSync(join(configs, "a.yaml"), join(configs, "b.yml"));
    symlinkSync(configs, join(root, "link"));
    for (const [path, directory] of [
      [join(configs, "a.yaml"), configs],
      [join(configs, "..", "configs", "a.yaml"), configs],
      [join(configs, "b.yml"), configs],
      [join(root, "link", "a.yaml"), join(root, "link")],
    ] as const) {
      expect(checkedConfigPath(path, directory)).toBe(join(configs, "a.yaml"));
    }
    // Whether it exists is found out when it is started.
    expect(checkedConfigPath(join(configs, "new", "C.YAML"), configs)).toBe(join(configs, "new", "C.YAML"));
    writeFileSync(join(configs, "..yaml.yaml"), "");
    expect(checkedConfigPath(join(configs, "..yaml.yaml"), configs)).toBe(join(configs, "..yaml.yaml"));
  });

  it("refuses all paths without a directory", () => {
    expect(refusalOf("a.yaml", "")).toBe("config dir is not configured; refusing to spawn from an unrestricted path");
  });

  it("refuses what is somewhere else, by whatever way", () => {
    const { root, configs } = sandbox();
    symlinkSync(join(root, "secret.yaml"), join(configs, "link.yaml"));
    symlinkSync(join(root, "nowhere.yaml"), join(configs, "dangling.yaml"));
    symlinkSync(root, join(configs, "up"));
    for (const path of [
      join(root, "secret.yaml"),
      join(configs, "..", "secret.yaml"),
      `${configs}-other/a.yaml`,
      join(configs, "link.yaml"),
      join(configs, "dangling.yaml"),
      join(configs, "dangling.yaml", "below.yaml"),
      join(configs, "up", "secret.yaml"),
      join(configs, "a.yaml", "below.yaml\0.yaml"),
    ]) {
      expect(refusalOf(path, configs), path).toBe(OUTSIDE);
    }
    expect(refusalOf(join(configs, "a.yaml"), join(root, "missing"))).toBe(OUTSIDE);
    symlinkSync(join(root, "gone"), join(root, "broken"));
    expect(refusalOf(join(configs, "a.yaml"), join(root, "broken"))).toBe(OUTSIDE);
  });

  it("refuses what is no configuration, and the directory itself", () => {
    const { root, configs } = sandbox();
    symlinkSync(join(root, "secret.txt"), join(configs, "x.txt"));
    for (const name of ["a.json", "a.yaml.txt", "yaml", "x.txt"]) {
      expect(refusalOf(join(configs, name), configs)).toBe("config_path must be a .yaml or .yml file");
    }
    const odd = join(root, "odd.yaml");
    mkdirSync(odd);
    expect(refusalOf(odd, odd)).toBe(OUTSIDE);
    expect(refusalOf(root, `${root}/x.yaml`)).toBe("config_path must be a .yaml or .yml file");
  });
});
