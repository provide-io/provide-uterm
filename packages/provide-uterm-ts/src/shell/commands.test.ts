//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the shell's commands answer, held against the reference over a server of the test's own. */

import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import * as render from "../render/index.ts";
import { loadGolden } from "../testing/golden.ts";
import * as limits from "./index.ts";
import { type AnimatedResult, CommandDispatcher, SHELL_COMMAND_HELP, SHELL_HELP, shellCommands } from "./index.ts";

interface Page {
  status: number;
  location: string | null;
  body_base64: string;
}

interface Row {
  name: string;
  line: string;
  pages: Record<string, Page>;
  asked: { method: string; path: string; body: string }[];
  output: string | null;
  animation: AnimatedResult | null;
}

type Sections = "fetch" | "urls" | "cast" | "render" | "flags" | "unknown";
const corpus = loadGolden<Record<Sections, Row[]> & { limits: Record<string, number> }>("shellcommands_golden.json");
const { limits: golden } = corpus;

let pages: Row["pages"] = {};
let asked: Row["asked"] = [];
let base = "";
const server = createServer(async (request, response) => {
  let body = "";
  for await (const part of request) {
    body += part;
  }
  asked.push({ method: request.method as string, path: request.url as string, body });
  const page = pages[request.url as string];
  const location = page?.location?.replace("{base}", base);
  response.writeHead(page?.status ?? 404, location === undefined ? {} : { Location: location });
  response.end(page === undefined ? "nothing here" : Buffer.from(page.body_base64, "base64"));
});

beforeAll(async () => {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
afterAll(() => {
  server.closeAllConnections();
  server.close();
});

const shell = new CommandDispatcher({ help: SHELL_HELP, commandHelp: SHELL_COMMAND_HELP, commands: shellCommands() });

describe.each(["fetch", "urls", "cast", "render", "flags", "unknown"] as const)(
  "the reference's rows: %s",
  (section) => {
    it.each(corpus[section])("$name", async (row) => {
      pages = row.pages;
      asked = [];
      const answer = await shell.dispatch(row.line.replace("{base}", base));
      expect(Array.isArray(answer) ? answer.join("") : null).toBe(row.output);
      expect(Array.isArray(answer) ? null : answer).toEqual(row.animation);
      expect(asked).toEqual(row.asked);
    });
  },
);

it("has the reference's limits", () => {
  expect({
    fetch_timeout_s: limits.FETCH_TIMEOUT_S,
    media_timeout_s: limits.MEDIA_TIMEOUT_S,
    download_bytes: limits.MAX_DOWNLOAD_BYTES,
    redirects: limits.MAX_REDIRECTS,
    recording_frames: limits.MAX_CAST_FRAMES,
    fps: limits.MAX_FPS,
    cols: render.MAX_COLS,
    rows: render.MAX_ROWS,
    animation_frames: render.MAX_FRAMES,
    animation_pixels: render.MAX_PIXELS,
    animation_output_chars: render.MAX_OUTPUT_CHARS,
  }).toEqual(golden);
});

describe("help", () => {
  const { help, command_help } = loadGolden<{ help: string; command_help: Record<string, string> }>(
    "dispatcher_golden.json",
  );

  it("lists what the reference's lists", () => {
    expect(SHELL_HELP).toBe(help);
    expect(Object.keys(SHELL_COMMAND_HELP).sort()).toEqual(Object.keys(command_help).sort());
  });

  it("says of each command what the reference says, but for the pictures it reads", () => {
    const { render: ours, ...rest } = SHELL_COMMAND_HELP;
    const { render: theirs, ...others } = command_help;
    expect(rest).toEqual(others);
    const same = (text = "") => text.split("\r\n").filter((line) => !/Supports PNG|Requires/.test(line));
    expect(same(ours)).toEqual(same(theirs));
    expect(ours).toContain("Supports PNG, JPEG, GIF, APNG, WebP, BMP and TIFF.\r\n");
  });
});

describe("what only a Worker has", () => {
  it.each([
    ["kv list", "SESSION_REGISTRY KV binding not available"],
    ["storage list", "storage not available in this context"],
    ["sessions", "list_kv_sessions not available in this context"],
    ["sessions killed", "list_kv_sessions not available in this context"],
    ["sessions kill s1", "SESSION_RUNTIME DO binding not available"],
    ["sessions kill", "SESSION_RUNTIME DO binding not available"],
  ])("%s", async (line, said) => {
    expect(await shell.dispatch(line)).toEqual([limits.errorMsg(said) + limits.PROMPT]);
  });
});
