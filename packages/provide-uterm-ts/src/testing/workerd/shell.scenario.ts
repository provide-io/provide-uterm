//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A session that is a shell in its object, in a workerd of this machine. */

import { once } from "node:events";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { crc32, deflateSync } from "node:zlib";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { CLEAR_SCREEN, PROMPT } from "../../shell/output.ts";
import { tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { loadGolden, must } from "../golden.ts";
import { LocalWorkerd, type Peer } from "./local-workerd.ts";

/** How long workerd keeps an object in memory that nobody has asked for anything, and some more. */
const ASLEEP_AFTER_MS = 14_000;
const LOOPBACK = "127.0.0.1";
const RECORDING = '{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n[0.1, "o", "b"]\n';

/** A picture of a single red pixel. */
function pixel(): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const size = Buffer.alloc(4);
    size.writeUInt32BE(data.length);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([size, body, sum]);
  };
  return Buffer.concat([
    Buffer.from("\x89PNG\r\n\x1a\n", "latin1"),
    chunk("IHDR", Buffer.from([0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0])),
    chunk("IDAT", deflateSync(Buffer.from([0, 255, 0, 0]))),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** A photo as the shared corpus has it. */
function photo(name: string): Buffer {
  const { rows } = loadGolden<{ rows: { name: string; data: string }[] }>("photos_golden.json");
  return Buffer.from(must(rows.find((row) => row.name === name)?.data, name), "base64");
}

/** The same picture, which says that it is as large as a camera's. */
function claimingToBeLarge(jpeg: Buffer): Buffer {
  const large = Buffer.from(jpeg);
  // The height and the width are 5 bytes after the marker that begins the picture.
  const at = large.indexOf(Buffer.from([0xff, 0xc0]));
  large.writeUInt16BE(3000, at + 5);
  large.writeUInt16BE(4000, at + 7);
  return large;
}

const JPEG = "JPEG, thinned 0";
const FILES: Record<string, string | Buffer> = {
  picture: pixel(),
  recording: RECORDING,
  jpeg: photo(JPEG),
  webp: photo("WebP, RGBA"),
  large: claimingToBeLarge(photo(JPEG)),
};

let app: LocalWorkerd;
let confined: LocalWorkerd;
let web: Server;
let page: string;
beforeAll(async () => {
  web = createServer((request, response) => {
    const [, name = ""] = String(request.url).split("/");
    response.end(FILES[name] ?? "there");
  }).listen(0, LOOPBACK);
  await once(web, "listening");
  page = `http://${LOOPBACK}:${(web.address() as AddressInfo).port}`;
  [app, confined] = await Promise.all([
    LocalWorkerd.start(),
    LocalWorkerd.start({ SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES: "true" }),
  ]);
});
afterAll(async () => {
  web?.close();
  await Promise.all([app?.stop(), confined?.stop()]);
});

const admin = async () => ({ token: await tokenFor("admin-1", ["admin"]) });

/** Start a shell, and wait for its prompt. */
async function shell(edge = app): Promise<{ id: string; browser: Peer }> {
  const call = { method: "POST", body: { connector_type: "ushell" }, ...(await admin()) };
  const { session_id: id } = (await (await edge.ask("/api/connect", call)).json()) as { session_id: string };
  const browser = await edge.connect(`/ws/browser/${id}/term`, await admin());
  expect(await browser.next("hello")).toMatchObject({ worker_online: true, input_mode: "open" });
  await said(browser, PROMPT);
  return { id, browser };
}

/** What is shown up to some text. */
async function said(browser: Peer, last: string): Promise<string> {
  let shown = "";
  while (!shown.endsWith(last)) {
    shown += String((await browser.next("term")).data);
  }
  return shown;
}

async function run(browser: Peer, line: string): Promise<string> {
  browser.say({ type: "input", data: `${line}\r` });
  return await said(browser, PROMPT);
}

describe("a shell in the object", () => {
  it("runs its commands, and shows no secret", async () => {
    const { id, browser } = await shell();
    expect(await run(browser, "help")).toContain("ushell commands");
    expect(await run(browser, "sessions")).toContain(id);
    const names = await run(browser, "env");
    expect(names).toContain("WORKER_BEARER_TOKEN");
    expect(names).not.toContain(WORKER_TOKEN);
    expect(await run(browser, "storage list")).toContain("no storage keys found");
    await run(browser, "kv set note text");
    expect(await run(browser, "kv get note")).toContain("text");
    await run(browser, "kv delete note");
    await browser.close();
  });

  it("asks the web, unless the address is internal and it may not", async () => {
    const { browser } = await shell();
    expect(await run(browser, `fetch ${page}/`)).toContain("HTTP 200");
    expect(await run(browser, `render --cols 1 ${page}/picture`)).toContain("255;0;0");
    await browser.close();
    const { browser: kept } = await shell(confined);
    expect(await run(kept, `fetch ${page}/`)).toContain("the address is internal or cannot be found");
    await kept.close();
  });

  it("draws a photo, and none that a Worker has no room for", async () => {
    const { browser } = await shell();
    for (const name of ["jpeg", "webp"]) {
      const drawn = await run(browser, `render --cols 2 --rows 1 ${page}/${name}`);
      expect(drawn).toContain("\x1b[38;2;");
      expect(drawn).not.toContain("error");
    }
    expect(await run(browser, `render ${page}/large`)).toContain("image is too large for a Worker");
    await browser.close();
  });

  it("plays a recording until Ctrl+C", async () => {
    const { browser } = await shell();
    browser.say({ type: "input", data: `cast --fps 20 --loop ${page}/recording\r` });
    expect(await said(browser, `${CLEAR_SCREEN}ab${CLEAR_SCREEN}ab`)).toContain("cast");
    browser.say({ type: "input", data: "\x03" });
    expect(await said(browser, PROMPT)).toMatch(/\^C\r\n/);
    expect(await run(browser, "nope")).toContain("unknown command");
    await browser.close();
  });

  it("ends a session, its own too", async () => {
    const { id, browser } = await shell();
    const statusOf = async (session: string) => (await app.ask(`/api/sessions/${session}`, await admin())).status;
    await app.worker("doomed");
    expect(await statusOf("doomed")).toBe(200);
    expect(await run(browser, "sessions kill doomed")).toContain("ended doomed");
    expect(await statusOf("doomed")).toBe(404);
    expect(await run(browser, "sessions kill doomed")).toContain("session not found: doomed");
    browser.say({ type: "input", data: `sessions kill ${id}\r` });
    expect((await browser.gone()).code).toBe(1001);
  });

  it("goes on after the object was asleep", async () => {
    const { id, browser } = await shell();
    browser.say({ type: "input", data: "sessions kill " });
    expect(await browser.next("term")).toMatchObject({ data: "sessions kill " });
    await sleep(ASLEEP_AFTER_MS);
    expect(await run(browser, "clear")).toBe(`\r\n${PROMPT}`);
    expect(await said(browser, PROMPT)).toContain(CLEAR_SCREEN);
    browser.say({ type: "ping" });
    // It was another runtime that answered.
    expect(Number((await browser.next("heartbeat")).runtime_activation_seq)).toBeGreaterThan(1);
    await browser.close();
    const status = (await (await app.ask(`/api/sessions/${id}`, await admin())).json()) as { connected: boolean };
    expect(status.connected).toBe(false);
  });
});
