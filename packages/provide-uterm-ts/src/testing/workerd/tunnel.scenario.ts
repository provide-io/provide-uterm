//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Tunnels, their links and the pages, in a workerd of this machine. */

import { setTimeout as sleep } from "node:timers/promises";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { CHANNEL_DATA, encodeControl, encodeFrame } from "../../tunnel/protocol.ts";
import { tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { ASLEEP_AFTER_MS, type Call, LocalWorkerd, type Peer } from "./local-workerd.ts";

let app: LocalWorkerd;
beforeAll(async () => {
  app = await LocalWorkerd.start();
});
afterAll(async () => await app?.stop());

interface Tunnel {
  tunnel_id: string;
  worker_token: string;
  share_url: string;
  control_url: string;
}

const maker = async (): Promise<Call> => ({ token: await tokenFor("ann", ["operator"]) });

async function makeTunnel(): Promise<Tunnel> {
  const response = await app.ask("/api/tunnels", { method: "POST", ...(await maker()), body: { display_name: "t" } });
  expect(response.status).toBe(200);
  return (await response.json()) as Tunnel;
}

/** Follow a link, and say where it leads and with which cookie. */
async function follow(link: string): Promise<{ status: number; location: string | null; headers: { Cookie: string } }> {
  const { pathname, search } = new URL(link);
  const response = await app.ask(pathname + search);
  const Cookie = response.headers.get("Set-Cookie")?.split(";")[0] ?? "";
  return { status: response.status, location: response.headers.get("Location"), headers: { Cookie } };
}

const shows = (text: string): Uint8Array => encodeFrame(CHANNEL_DATA, Buffer.from(text));

describe("a tunnel", () => {
  it("shows its guests what its agent does, and lets the one drive who may", async () => {
    const tunnel = await makeTunnel();
    const agent = await app.connect(`/tunnel/${tunnel.tunnel_id}`, { token: tunnel.worker_token });
    agent.say(encodeControl({ type: "open", channel: 1 }));
    agent.say(shows("$ "));

    const guest = await follow(tunnel.share_url);
    expect(guest).toMatchObject({ status: 302, location: `/app/session/${tunnel.tunnel_id}` });
    const driver = await follow(tunnel.control_url);
    expect(driver).toMatchObject({ status: 302, location: `/app/operator/${tunnel.tunnel_id}` });
    // Each link lets one in.
    expect((await follow(tunnel.share_url)).status).toBe(404);

    const page = await app.ask(guest.location as string, { headers: guest.headers });
    expect(page.status).toBe(200);
    expect(await page.text()).toContain('"share_role":"viewer"');

    const enter = async ({ headers }: { headers: { Cookie: string } }): Promise<Peer> =>
      await app.connect(`/ws/browser/${tunnel.tunnel_id}/term`, { headers });
    const looking = await enter(guest);
    expect(await looking.next("snapshot")).toMatchObject({ screen: "$ " });
    const driving = await enter(driver);
    await driving.next("hello");
    driving.say("ls é\r");
    expect(await agent.nextBytes()).toEqual(Buffer.from(shows("ls é\r")));
    agent.say(shows("a.txt\r\n"));
    expect(await looking.next("term")).toMatchObject({ data: "a.txt\r\n" });

    // Nobody comes back with what was revoked, though the registry was just read.
    const path = `/api/tunnels/${tunnel.tunnel_id}/tokens`;
    expect((await app.ask(path, { method: "DELETE", ...(await maker()) })).status).toBe(200);
    expect(await app.upgrade(`/ws/browser/${tunnel.tunnel_id}/term`, { headers: guest.headers })).toBe(401);
    expect(await app.upgrade(`/tunnel/${tunnel.tunnel_id}`, { token: tunnel.worker_token })).toBe(403);
    expect((await app.ask(guest.location as string, { headers: guest.headers })).status).toBe(401);
  });

  it("closes what its links opened when they are revoked", async () => {
    const { tunnel_id: id, share_url: link, worker_token: token } = await makeTunnel();
    const { headers } = await follow(link);
    const agent = await app.connect(`/tunnel/${id}`, { token });
    const [guest, own] = [
      await app.connect(`/ws/browser/${id}/term`, { headers }),
      await app.connect(`/ws/browser/${id}/term`, await maker()),
    ];
    await Promise.all([guest.next("hello"), own.next("hello")]);
    // Who came with what is known to the next runtime as well.
    await sleep(ASLEEP_AFTER_MS);
    expect((await app.ask(`/api/tunnels/${id}/tokens`, { method: "DELETE", ...(await maker()) })).status).toBe(200);
    expect(await guest.gone()).toEqual({ code: 4410, reason: "viewer access revoked" });
    expect(await agent.gone()).toEqual({ code: 4410, reason: "the token of this tunnel is no longer valid" });
    await own.next("worker_disconnected");
    own.say({ type: "ping" });
    await own.next("heartbeat");
    await own.close();
  });

  it("closes a terminal when the sign-in ends that opened it, though the object sleeps", async () => {
    const { tunnel_id: id } = await makeTunnel();
    // It is over as long as the clocks may differ, but for a little more than it takes to fall asleep.
    const exp = Math.trunc(Date.now() / 1000) - 30 + ASLEEP_AFTER_MS / 1000 + 3;
    const token = await tokenFor("ann", ["operator"], { exp });
    const own = await app.connect(`/ws/browser/${id}/term`, { token });
    await own.next("hello");
    await sleep(ASLEEP_AFTER_MS);
    expect(own.closed).toBeUndefined();
    expect(await own.gone()).toEqual({ code: 4401, reason: "your sign-in has ended" });
    expect(await app.upgrade(`/ws/browser/${id}/term`, { token })).toBe(401);
  });

  it("closes the terminals of those it is no longer shown to", async () => {
    const { tunnel_id: id } = await makeTunnel();
    const change = async (visibility: string): Promise<void> => {
      const asked = { method: "PATCH", ...(await maker()), body: { visibility } };
      expect((await app.ask(`/api/sessions/${id}`, asked)).status).toBe(200);
    };
    await change("operator");
    const other = await app.connect(`/ws/browser/${id}/term`, { token: await tokenFor("bob", ["operator"]) });
    await other.next("hello");
    await change("private");
    expect(await other.gone()).toEqual({ code: 4403, reason: "your access to this session has changed" });
  });

  it("shows a character whole of which the object slept through the middle", async () => {
    const agent = await app.connect("/tunnel/halves", { token: WORKER_TOKEN });
    const looking = await app.connect("/ws/browser/halves/term", { token: await tokenFor("admin-1", ["admin"]) });
    await looking.next("hello");
    const bytes = Buffer.from("a\u{1f600}b");
    agent.say(encodeFrame(CHANNEL_DATA, bytes.subarray(0, 3)));
    expect(await looking.next("term")).toMatchObject({ data: "a" });
    await sleep(ASLEEP_AFTER_MS);
    agent.say(encodeFrame(CHANNEL_DATA, bytes.subarray(3)));
    expect(await looking.next("term")).toMatchObject({ data: "\u{1f600}b" });
    looking.say({ type: "ping" });
    // It was another runtime that went on with it.
    expect(Number((await looking.next("heartbeat")).runtime_activation_seq)).toBeGreaterThan(1);
    agent.say(encodeFrame(CHANNEL_DATA, bytes.subarray(0, 3)));
    expect(await looking.next("term")).toMatchObject({ data: "a" });
    await agent.close();
    expect(await looking.next("term")).toMatchObject({ data: "\ufffd" });
    await looking.close();
  });

  it("hangs up on an agent that does not speak in bytes", async () => {
    const agent = await app.connect("/tunnel/other", { token: WORKER_TOKEN });
    agent.say("text");
    expect(await agent.gone()).toEqual({ code: 1003, reason: "binary expected" });
  });
});

describe("a made-up link", () => {
  it("starts no object", async () => {
    const { tunnel_id: id } = await makeTunnel();
    const before = await app.objects();
    for (const path of [`/s/${id}`, `/s/${id}?invite=made-up`, "/s/nowhere?invite=made-up"]) {
      expect((await app.ask(path, { headers: { Cookie: `uterm_tunnel_${id}=made-up` } })).status).toBe(404);
    }
    expect((await app.ask(`/app/session/${id}`, { headers: { Cookie: `uterm_tunnel_${id}=x` } })).status).toBe(401);
    expect(await app.objects()).toBe(before);
  });
});

describe("the frontend", () => {
  it("is served under the headers of every answer, and only its files are", async () => {
    for (const [path, type, text] of [
      ["/hijack.html", "text/html", "hijack-1.js"],
      ["/assets/hijack-1.js", "text/javascript", "hijack();"],
      ["/assets/assets/main-1.js", "text/javascript", "main();"],
      ["/assets/assets/main-1.css", "text/css", "main {}"],
    ] as const) {
      const response = await app.ask(path);
      expect([path, response.status]).toEqual([path, 200]);
      expect(response.headers.get("Content-Type")).toContain(type);
      expect(response.headers.get("X-Content-Type-Options")).toBe("nosniff");
      expect(await response.text()).toContain(text);
      const headers = { "If-None-Match": response.headers.get("ETag") as string };
      expect((await app.ask(path, { headers })).status).toBe(304);
    }
    for (const path of ["/index.html", "/assets/x.js", "/assets/..%2f..%2fwrangler.toml", "/assets//x.test/a.js"]) {
      const response = await app.ask(path);
      expect([path, response.status, await response.text()]).toEqual([path, 404, "not found"]);
    }
    // Not without the Worker being asked.
    expect((await app.ask("/vite-manifest.json")).status).toBe(404);
  });

  it("has pages for who signed in", async () => {
    expect((await app.ask("/")).status).toBe(401);
    const response = await app.ask("/", await maker());
    expect([response.status, response.headers.get("Cache-Control")]).toEqual([200, "no-store"]);
    expect(await response.text()).toContain("src='/assets/assets/main-1.js'");
  });
});
