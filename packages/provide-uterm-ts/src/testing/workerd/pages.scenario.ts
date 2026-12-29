//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The pages of a deployment with the frontend of this checkout, in a workerd of
 * this machine.
 *
 * The frontend is built for it, into a folder of its own, so that what an
 * earlier build left behind cannot stand in for a file that is missing.
 */

import { execFile } from "node:child_process";
import { copyFile, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { ORIGIN, tokenFor } from "../cf-callers.ts";
import { LocalWorkerd } from "./local-workerd.ts";

const REPO_ROOT = fileURLToPath(new URL("../../../../../", import.meta.url));
const BUILD_TIMEOUT_MS = 120_000;
const KINDS = ["session", "operator", "replay", "inspect"];
const FILES = ["hijack.html", "terminal.html", "vnc.html", "panels.html"];
const PAGES = [
  ...["/", "/app/", "/app/connect", ...KINDS.map((kind) => `/app/${kind}/s1`)],
  ...FILES.flatMap((name) => [`/${name}`, `/assets/${name}`]),
];
/** What a page loads as soon as it is read. */
const LOADED = /<(?:script|link)\b[^>]*?\b(?:src|href)=["']([^"']+)["']/g;

/** As `npm run build:frontend` does. */
async function build(folder: string): Promise<void> {
  const vite = join(REPO_ROOT, "node_modules/vite/bin/vite.js");
  for (const name of ["provide-uterm-frontend", "provide-uterm-app"]) {
    await promisify(execFile)(process.execPath, [vite, "build", "--outDir", folder, "--logLevel", "error"], {
      cwd: join(REPO_ROOT, "packages", name),
      env: { PATH: process.env.PATH, HOME: folder },
    });
  }
  await copyFile(join(folder, ".vite/manifest.json"), join(folder, "vite-manifest.json"));
}

let folder: string;
let app: LocalWorkerd;
beforeAll(async () => {
  folder = await mkdtemp(join(tmpdir(), "uterm-frontend-"));
  await build(folder);
  app = await LocalWorkerd.start({}, undefined, folder);
}, BUILD_TIMEOUT_MS);
afterAll(async () => {
  await app?.stop();
  await rm(folder, { recursive: true, force: true });
});

describe("a page", () => {
  it.each(PAGES)("finds every file that it names: %s", async (page) => {
    const admin = { token: await tokenFor("admin-1", ["admin"]) };
    const response = await app.ask(page, admin);
    expect(response.status).toBe(200);
    const named = [...(await response.text()).matchAll(LOADED)]
      .map(([, name]) => new URL(name as string, `${ORIGIN}${page}`))
      .filter(({ origin }) => origin === ORIGIN)
      .map(({ pathname }) => pathname);
    expect(named.some((name) => name.endsWith(".js"))).toBe(true);
    for (const name of named) {
      expect([name, (await app.ask(name)).status]).toEqual([name, 200]);
    }
  });
});
