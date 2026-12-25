//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The files of the frontend: which of them there are, and how they are sent. */

import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { getLogger } from "../telemetry/index.ts";
import { frontendFile, readBuild } from "./frontend-files.ts";

let home: string;
let root: string;

beforeAll(() => {
  home = mkdtempSync(join(tmpdir(), "uterm-frontend-"));
  root = join(home, "frontend");
  mkdirSync(join(root, "assets"), { recursive: true });
  writeFileSync(join(home, "outside.js"), "secret");
  for (const name of ["main.js", "a.css", "p.html", "f.woff2", "i.svg", "data", "UP.JS", "m.map"]) {
    writeFileSync(join(root, "assets", name), `the ${name}`);
  }
  symlinkSync(join(home, "outside.js"), join(root, "assets", "leads-out.js"));
  symlinkSync("main.js", join(root, "assets", "leads-in.js"));
  execFileSync("mkfifo", [join(root, "assets", "pipe.js")]);
  utimesSync(join(root, "assets", "main.js"), 1_700_000_000, 1_700_000_000);
});

afterAll(() => rmSync(home, { recursive: true, force: true }));

const get = (path: string, headers: Record<string, string> = {}, method = "GET") =>
  frontendFile(root, path, new Request("http://localhost/", { method, headers }));

describe("a file of the frontend", () => {
  it.each([
    ["main.js", "text/javascript; charset=utf-8"],
    ["UP.JS", "text/javascript; charset=utf-8"],
    ["a.css", "text/css; charset=utf-8"],
    ["p.html", "text/html; charset=utf-8"],
    ["f.woff2", "font/woff2"],
    ["i.svg", "image/svg+xml"],
    ["m.map", "application/json"],
    ["data", "application/octet-stream"],
    ["leads-in.js", "text/javascript; charset=utf-8"],
  ])("is sent as what it is: %s", async (name, type) => {
    const answer = get(`assets/${name}`) as Response;
    expect([answer.status, answer.headers.get("content-type")]).toEqual([200, type]);
    expect(answer.headers.get("content-disposition")).toBeNull();
    expect(await answer.text()).toBe(`the ${name === "leads-in.js" ? "main.js" : name}`);
  });

  it.each([
    "",
    "assets",
    "assets/",
    "/assets/main.js",
    "assets//main.js",
    "assets/./main.js",
    "assets/../assets/main.js",
    "../outside.js",
    "assets/leads-out.js",
    "assets/pipe.js",
    "assets/none.js",
    "assets%2fmain.js",
    "assets%2Fmain.js",
    "assets%5cmain.js",
    "assets/main.js%00",
    "assets/%zz",
    "a".repeat(5000),
  ])("is not there: %j", (path) => {
    expect(get(path)).toBeUndefined();
  });

  it("is not sent again to who has it", async () => {
    const first = get("assets/main.js") as Response;
    const etag = first.headers.get("etag") as string;
    const changed = first.headers.get("last-modified") as string;
    expect(changed).toBe("Tue, 14 Nov 2023 22:13:20 GMT");
    for (const [headers, status] of [
      [{ "if-none-match": etag }, 304],
      [{ "if-none-match": `"other", W/${etag}` }, 304],
      [{ "if-none-match": " * " }, 304],
      [{ "if-none-match": '"other"' }, 200],
      // What it names decides, whatever the time.
      [{ "if-none-match": '"other"', "if-modified-since": changed }, 200],
      [{ "if-modified-since": changed }, 304],
      [{ "if-modified-since": "Tue, 14 Nov 2023 22:13:19 GMT" }, 200],
      [{ "if-modified-since": "whenever" }, 200],
    ] as const) {
      const answer = get("assets/main.js", headers) as Response;
      expect([headers, answer.status]).toEqual([headers, status]);
      expect(answer.headers.get("etag")).toBe(etag);
      expect(await answer.text()).toBe(status === 304 ? "" : "the main.js");
    }
  });

  it("is sent in part, and as its headers alone", async () => {
    const part = get("assets/main.js", { range: "bytes=4-7" }) as Response;
    expect([part.status, await part.text()]).toEqual([206, "main"]);
    const head = get("assets/main.js", {}, "HEAD") as Response;
    expect([head.status, head.headers.get("content-length"), await head.text()]).toEqual([200, "11", ""]);
  });
});

describe("the manifests of a build", () => {
  const said: string[] = [];
  const logger = { ...getLogger("test"), warn: (_fields: unknown, event?: string) => said.push(String(event)) };

  function build(files: Record<string, string>) {
    const directory = mkdtempSync(join(home, "build-"));
    mkdirSync(join(directory, ".vite"));
    for (const [name, text] of Object.entries(files)) {
      writeFileSync(join(directory, name), text);
    }
    return readBuild(directory, logger as never);
  }

  it.each([
    [{}, undefined, undefined],
    [{ "vite-manifest.json": "1", ".vite/manifest.json": "2" }, 1, undefined],
    [{ ".vite/manifest.json": "2" }, 2, undefined],
    [{ "vanilla-manifest.json": "1", ".vite/vanilla-manifest.json": "2" }, undefined, 2],
    [{ "vanilla-manifest.json": "1" }, undefined, 1],
  ])("are the first there are: %j", (files, vite, vanilla) => {
    expect(build(files)).toEqual({ vite, vanilla });
    expect(said).toEqual([]);
  });

  it("are as good as none when they cannot be read, and that is said", () => {
    expect(build({ "vite-manifest.json": "{", "vanilla-manifest.json": "[]" })).toEqual({
      vite: undefined,
      vanilla: [],
    });
    expect(said).toEqual(["frontend_manifest_unreadable"]);
  });
});
