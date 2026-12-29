//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** JSON that nests deep, at every place where workerd is sent some, each time with a good one after it. */

import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, encodeFrame } from "../../tunnel/protocol.ts";
import { tokenFor } from "../cf-callers.ts";
import { type Call, LocalWorkerd, type Peer } from "./local-workerd.ts";

const LEVELS = [5000, 200_000];
const nested = (depth: number, fields = ""): string =>
  `{${fields}"n":${"[".repeat(depth - 1)}${"]".repeat(depth - 1)}}`;

let app: LocalWorkerd;
let admin: Call;
beforeAll(async () => {
  app = await LocalWorkerd.start();
  admin = { token: await tokenFor("root", ["admin"]) };
});
afterAll(async () => await app?.stop());

/** The runtime that a browser is connected to. */
async function runtimeOf(browser: Peer): Promise<unknown> {
  browser.say({ type: "ping" });
  return (await browser.next("heartbeat")).runtime_incarnation;
}

describe.each(LEVELS)("JSON of %i levels", (depth) => {
  it.each([0, 1])("is no token, part %i", async (part) => {
    const parts = (admin.token as string).split(".");
    parts[part] = Buffer.from(nested(depth)).toString("base64url");
    // The longer ones are more than a request's headers may hold.
    const status = await app.ask("/api/sessions", { token: parts.join(".") }).then(
      (response) => response.status,
      // Or the connection is closed while they are still being sent.
      () => 431,
    );
    expect(status).toBe(depth > 5000 ? 431 : 401);
    expect((await app.ask("/api/sessions", admin)).status).toBe(200);
  });

  it("is no body", async () => {
    const LOGIN = '"event":"open","username":"ann","tty":"/dev/pts/3",';
    const MODE = '"input_mode":"open",';
    const send = async (path: string, body: string) => (await app.ask(path, { method: "POST", ...admin, body })).status;
    // The second one is read by a session's object.
    for (const [path, fields] of [
      ["/api/pam-events", LOGIN],
      [`/worker/body-${depth}/input_mode`, MODE],
    ] as const) {
      expect(await send(path, nested(depth, fields))).toBe(400);
      expect(await send(path, nested(3, fields))).toBe(200);
    }
  });

  it("is no frame of a worker or a browser", async () => {
    const id = `frames-${depth}`;
    const worker = await app.worker(id);
    const browser = await app.connect(`/ws/browser/${id}/term`, admin);
    const before = await runtimeOf(browser);
    const json = nested(depth, '"type":"ping","screen":"$ ",');
    const frame = `\x10\x02${json.length.toString(16).padStart(8, "0")}:${json}`;
    for (const peer of [worker, browser]) {
      peer.say(frame);
      expect(await peer.next("error")).toMatchObject({ message: "control payload nests deeper than 32" });
    }
    worker.say({ type: "snapshot", screen: "$ ", ts: 1 });
    expect(await browser.next("snapshot")).toMatchObject({ screen: "$ " });
    expect(await runtimeOf(browser)).toBe(before);
  });

  it("is no frame of a tunnel", async () => {
    const response = await app.ask("/api/tunnels", { method: "POST", ...admin, body: { display_name: "t" } });
    const { tunnel_id: id, worker_token: token } = (await response.json()) as {
      tunnel_id: string;
      worker_token: string;
    };
    const agent = await app.connect(`/tunnel/${id}`, { token });
    const browser = await app.connect(`/ws/browser/${id}/term`, admin);
    const before = await runtimeOf(browser);
    agent.say(encodeFrame(CHANNEL_CONTROL, Buffer.from(nested(depth, '"type":"open",'))));
    agent.say(encodeFrame(CHANNEL_HTTP, Buffer.from(nested(depth, '"type":"http_req","id":"private-frame",'))));
    agent.say(encodeFrame(CHANNEL_HTTP, Buffer.from(nested(3, '"type":"http_req","id":"flat",'))));
    expect(await browser.next("http_req")).toMatchObject({ id: "flat" });
    await expect.poll(() => app.log.includes("worker_tunnel_frame_invalid")).toBe(true);
    const warnings = app.log.split("\n").filter((line) => line.includes("worker_tunnel_frame_invalid"));
    for (const line of warnings) {
      expect(line).toContain("provide.uterm.cloudflare");
      expect(line).not.toContain("private-frame");
      expect(line).not.toContain(id);
      expect(line).not.toContain(token);
    }
    agent.say(encodeFrame(CHANNEL_DATA, Buffer.from("$ ")));
    expect(await browser.next("term")).toMatchObject({ data: "$ " });
    expect(await runtimeOf(browser)).toBe(before);
  });
});
