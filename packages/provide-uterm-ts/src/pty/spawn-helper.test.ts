//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The program that node-pty starts others with, as npm leaves it when it runs no install scripts. */

import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { beforeEach, describe, expect, it, onTestFinished } from "vitest";
import { helperOf, makeRunnable, nodePty } from "./spawn-helper.ts";

const PREBUILT = join("prebuilds", `${process.platform}-${process.arch}`, "spawn-helper");
const INSTALLED = join(dirname(createRequire(import.meta.url).resolve("node-pty/package.json")), PREBUILT);

let root: string;
beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "uterm-helper-"));
  onTestFinished(() => rmSync(root, { recursive: true }));
});

/** A helper at `path` below the root, with `mode`. */
function helper(mode: number, path = PREBUILT): string {
  const file = join(root, path);
  mkdirSync(dirname(file), { recursive: true });
  // The real one where there is one, and a program that ends well elsewhere.
  if (existsSync(INSTALLED)) {
    copyFileSync(INSTALLED, file);
  } else {
    writeFileSync(file, "#!/bin/sh\n");
  }
  chmodSync(file, mode);
  return file;
}

const mode = (file: string) => statSync(file).mode & 0o777;

describe("the helper of node-pty", () => {
  it("can be run once it was looked at", () => {
    const file = helper(0o644);
    expect(spawnSync(file).error).toMatchObject({ code: "EACCES" });
    makeRunnable(file);
    expect(spawnSync(file).error).toBeUndefined();
  });

  it.each([
    [0o644, 0o755],
    [0o600, 0o700],
    [0o640, 0o750],
    [0o700, 0o700],
    [0o555, 0o555],
  ])("may be run by whoever may read it: %o", (before, after) => {
    const file = helper(before);
    makeRunnable(file);
    expect(mode(file)).toBe(after);
  });

  it("is left alone when it is somebody else's, and says what to do", () => {
    const file = helper(0o644);
    expect(() => makeRunnable(file, (process.getuid?.() ?? 0) + 1)).toThrow(
      `no terminal can be started: this may not be run, and its owner has to say: chmod a+x '${file}'`,
    );
    expect(mode(file)).toBe(0o644);
    // One that may be run is nobody's business.
    chmodSync(file, 0o755);
    makeRunnable(file, (process.getuid?.() ?? 0) + 1);
  });

  it("says what to do when it cannot be changed", () => {
    const file = helper(0o644);
    const failing = () => {
      throw Object.assign(new Error("read-only"), { code: "EROFS" });
    };
    expect(() => makeRunnable(file, process.getuid?.(), failing)).toThrow(`chmod a+x '${file}'`);
  });

  it("is the one that was built, before that which came along", () => {
    expect(helperOf(root)).toBeUndefined();
    const [came, debug, built] = [
      helper(0o644),
      helper(0o644, "build/Debug/spawn-helper"),
      helper(0o644, "build/Release/spawn-helper"),
    ];
    expect(helperOf(root)).toBe(built);
    rmSync(built);
    expect(helperOf(root)).toBe(debug);
    rmSync(debug);
    expect(helperOf(root)).toBe(came);
  });

  it("is looked at before node-pty is used, where it has one", async () => {
    helper(0o644);
    const spawn = (await nodePty(root)).spawn;
    expect(mode(join(root, PREBUILT))).toBe(0o755);
    rmSync(join(root, PREBUILT));
    expect((await nodePty(root)).spawn).toBe(spawn);
    expect((await nodePty()).spawn).toBe(spawn);
  });
});
