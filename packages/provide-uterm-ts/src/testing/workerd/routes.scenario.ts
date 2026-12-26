//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The Worker's HTTP routes, in a workerd of this machine.
 *
 * Every answer has gone from the object through the Worker, and what is told
 * to a session comes out at the sockets of others.
 */

import { createHmac } from "node:crypto";
import { createServer, type IncomingHttpHeaders, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { type Call, LocalWorkerd, type Peer } from "./local-workerd.ts";

const LOOPBACK = "127.0.0.1";
/** What is said to the registry is seen at once here, but it is said after the answer. */
const REGISTRY_MS = 500;

let app: LocalWorkerd;
beforeAll(async () => {
  app = await LocalWorkerd.start();
});
afterAll(async () => await app?.stop());

type Answer = [number, Record<string, unknown>];

async function as(who: string, method: string, path: string, body?: unknown): Promise<Answer> {
  const [subject, role] = who.split("/") as [string, string];
  const call: Call = { method, token: await tokenFor(subject, [role]), body };
  const response = await app.ask(path, call);
  return [response.status, (await response.json()) as Record<string, unknown>];
}

const ROOT = "root/admin";
const workerOf = async (id: string): Promise<Peer> => await app.worker(id);
/** Somebody who looks on at a session, which is for everybody from then on. */
const watcherOf = async (id: string): Promise<Peer> => {
  expect((await as(ROOT, "PATCH", `/api/sessions/${id}`, { visibility: "public" }))[0]).toBe(200);
  const peer = await app.connect(`/ws/browser/${id}/term`, { token: await tokenFor("eve", ["viewer"]) });
  await peer.next("hello");
  return peer;
};

describe("the sessions there are", () => {
  it("have names in any script, and go when an admin says so", async () => {
    const name = "端末-é";
    const worker = await workerOf(encodeURIComponent(name));
    const watching = await watcherOf(encodeURIComponent(name));
    worker.say("hi");
    expect(await watching.next("term")).toMatchObject({ data: "hi" });
    const [, sessions] = (await as(ROOT, "GET", "/api/sessions")) as [number, unknown];
    expect(sessions).toEqual([expect.objectContaining({ session_id: name, lifecycle_state: "running" })]);

    const remove = async (who: string, state: string) =>
      await as(who, "DELETE", "/api/sessions", { filter: { state } });
    expect((await remove("eve/viewer", "running"))[0]).toBe(403);
    expect(await remove(ROOT, "stopped")).toEqual([200, { ok: true, deleted: 0 }]);
    expect(await remove(ROOT, "running")).toEqual([200, { ok: true, deleted: 1 }]);
    expect((await watching.gone()).code).toBe(1001);
    expect(await as(ROOT, "GET", "/api/sessions")).toEqual([200, []]);
  });

  it("have nothing for anybody but an admin when they are a shell", async () => {
    const [status, { session_id: id }] = await as(ROOT, "POST", "/api/connect", { connector_type: "ushell" });
    expect(status).toBe(200);
    expect((await as("eve/operator", "POST", "/api/connect", { connector_type: "ushell" }))[0]).toBe(403);
    expect((await as("eve/operator", "GET", `/api/sessions/${id}`))[0]).toBe(403);
    expect((await as(ROOT, "GET", `/api/sessions/${id}`))[0]).toBe(200);
    expect(await app.upgrade(`/ws/worker/${id}/term`, { token: WORKER_TOKEN })).toBe(403);
    expect(await as("eve/operator", "GET", "/api/sessions")).toEqual([200, []]);
    expect((await as(ROOT, "DELETE", `/api/sessions/${id}`))[0]).toBe(200);
  });
});

describe("the hijack over HTTP", () => {
  it("is taken, used and given back", async () => {
    const worker = await workerOf("h1");
    const watching = await watcherOf("h1");
    expect((await as("eve/viewer", "POST", "/worker/h1/hijack/acquire", { owner: "eve" }))[0]).toBe(403);
    // Nobody but an admin takes a hijack this way in the open mode.
    expect((await as(ROOT, "POST", "/worker/h1/input_mode", { input_mode: "hijack" }))[0]).toBe(200);
    const [status, taken] = await as(ROOT, "POST", "/worker/h1/hijack/acquire", { owner: "bot", lease_s: 30 });
    expect([status, taken]).toMatchObject([200, { ok: true, owner: "bot" }]);
    const hijack = `/worker/h1/hijack/${taken.hijack_id}`;
    expect(await worker.next("control")).toMatchObject({ action: "pause", owner: "bot" });
    expect((await as("other/admin", "POST", `${hijack}/send`, { keys: "no" }))[0]).toBe(409);
    expect((await as(ROOT, "POST", `${hijack}/send`, { keys: "ls\r" }))[0]).toBe(200);
    expect(await worker.next("term")).toMatchObject({ data: "ls\r" });
    worker.say({ type: "snapshot", screen: "a.txt\n$ ", ts: 1 });
    await watching.next("snapshot");
    expect((await as(ROOT, "GET", `${hijack}/snapshot`))[1]).toMatchObject({ snapshot: { screen: "a.txt\n$ " } });
    expect((await as(ROOT, "POST", `${hijack}/release`))[0]).toBe(200);
    expect(await worker.next("control")).toMatchObject({ action: "resume" });
  });
});

describe("a session's own routes", () => {
  it("say what happened, page by page and to who comes back for more", async () => {
    const worker = await workerOf("e1");
    const watching = await watcherOf("e1");
    worker.say("one");
    await watching.next("term");
    const [, page] = await as("eve/viewer", "GET", "/api/sessions/e1/events?limit=1");
    expect(page).toMatchObject({ has_more: true });
    const token = await tokenFor("eve", ["viewer"]);
    // A stream ends with what there is, so that it keeps no object awake. A
    // browser comes back by itself, and says what it has.
    const stream = async (headers: Record<string, string> = {}): Promise<string> => {
      const response = await app.ask("/api/sessions/e1/events/stream", { token, headers });
      expect(response.headers.get("Content-Type")).toContain("text/event-stream");
      return await response.text();
    };
    const first = await stream();
    expect(first).toContain('"one"');
    worker.say("two");
    await watching.next("term");
    const last = [...first.matchAll(/^id: ?(\d+)$/gm)].at(-1)?.[1] as string;
    const second = await stream({ "Last-Event-ID": last });
    expect(second).toContain('"two"');
    expect(second).not.toContain('"one"');
    const download = await app.ask("/api/sessions/e1/recording/download", { token });
    expect(download.headers.get("Content-Disposition")).toContain("attachment");
    const lines = (await download.text()).trim().split("\n");
    expect(lines.length).toBeGreaterThanOrEqual(3);
    expect(lines.map((line) => JSON.parse(line))).toHaveLength(lines.length);
  });

  it("take it away for good", async () => {
    const [, made] = await as("ann/operator", "POST", "/api/connect", { display_name: "gone" });
    const id = made.session_id as string;
    const worker = await workerOf(id);
    expect((await as("bob/operator", "DELETE", `/api/sessions/${id}`))[0]).toBe(403);
    expect((await as("ann/operator", "PATCH", `/api/sessions/${id}`, { display_name: "new" }))[1]).toMatchObject({
      display_name: "new",
    });
    expect((await as("ann/operator", "DELETE", `/api/sessions/${id}`))[0]).toBe(200);
    await worker.gone();
    await sleep(REGISTRY_MS);
    expect((await as("ann/operator", "GET", `/api/sessions/${id}`))[0]).toBe(404);
    const [, listed] = await as(ROOT, "GET", "/api/sessions");
    expect(JSON.stringify(listed)).not.toContain(id);
  });

  it("register webhooks for who may, and to where they may", async () => {
    const [, made] = await as("ann/operator", "POST", "/api/connect");
    const hooks = `/api/sessions/${made.session_id}/webhooks`;
    const url = "https://hooks.example.test/in?token=abc"; // pragma: allowlist secret
    expect((await as("bob/viewer", "POST", hooks, { url }))[0]).toBe(403);
    expect((await as("ann/operator", "POST", hooks, { url: `https://${LOOPBACK}/` }))[0]).toBe(422);
    const [status, hook] = await as("ann/operator", "POST", hooks, { url, event_types: ["nothing"] });
    expect([status, hook.url]).toEqual([200, "https://hooks.example.test/in?***"]);
    expect((await as("ann/operator", "GET", hooks))[1]).toEqual({ webhooks: [hook] });
    expect((await as("ann/operator", "DELETE", `${hooks}/${hook.webhook_id}`))[0]).toBe(200);
    expect((await as("ann/operator", "GET", hooks))[1]).toEqual({ webhooks: [] });
  });
});

describe("what is kept in the registry", () => {
  it("are profiles, by which sessions are made", async () => {
    const [, profile] = await as("ann/operator", "POST", "/api/profiles", { name: "box", host: "box.test", port: 22 });
    const path = `/api/profiles/${profile.profile_id}`;
    expect((await as("bob/viewer", "GET", path))[0]).toBe(403);
    expect((await as("ann/operator", "PUT", path, { visibility: "shared" }))[0]).toBe(200);
    expect((await as("bob/viewer", "GET", "/api/profiles"))[1]).toMatchObject([{ name: "box" }]);
    const [status, made] = await as("bob/operator", "POST", `${path}/connect`);
    expect([status, made]).toMatchObject([200, { owner: "bob", connector_config: { host: "box.test", port: 22 } }]);
    expect((await as("ann/operator", "DELETE", path))[0]).toBe(200);
    expect((await as("ann/operator", "GET", path))[0]).toBe(404);
  });

  it("are logins elsewhere", async () => {
    const login = { event: "open", username: "alice", tty: "/dev/pts/3" };
    const listed = async (): Promise<string> => JSON.stringify((await as("bob/operator", "GET", "/api/sessions"))[1]);
    expect((await as("relay/viewer", "POST", "/api/pam-events", login))[0]).toBe(403);
    expect((await as("relay/operator", "POST", "/api/pam-events", login))[0]).toBe(200);
    expect(await listed()).toContain("pam-alice-3");
    expect((await as("relay/operator", "POST", "/api/pam-events", { ...login, event: "close" }))[0]).toBe(200);
    expect(await listed()).not.toContain("pam-alice-3");
  });
});

describe("a webhook in workerd", () => {
  const received: Array<{ url: string | undefined; headers: IncomingHttpHeaders; body: string }> = [];
  let receiver: Server;
  let probe: LocalWorkerd;
  let origin = "";
  beforeAll(async () => {
    receiver = createServer(async (request, response) => {
      let body = "";
      for await (const chunk of request) {
        body += chunk;
      }
      received.push({ url: request.url, headers: request.headers, body });
      if (request.url === "/moved") {
        response.writeHead(307, { Location: "/in" });
      }
      response.end();
    });
    await new Promise<void>((resolve) => receiver.listen(0, LOOPBACK, resolve));
    origin = `http://${LOOPBACK}:${(receiver.address() as AddressInfo).port}`;
    probe = await LocalWorkerd.start({}, "src/testing/workerd/webhook-probe.ts");
  });
  afterAll(async () => {
    await probe?.stop();
    receiver?.closeAllConnections();
    await new Promise((resolve) => receiver.close(resolve));
  });

  const SIGNING = { secret: "s3cret" }; // pragma: allowlist secret
  const post = async (path: string): Promise<unknown> => {
    const sent = { url: `${origin}${path}`, body: '{"a":"\u00e9"}', ...SIGNING };
    return await (await probe.ask("/", { method: "POST", body: sent })).json();
  };

  it("arrives with its headers and signature", async () => {
    expect(await post("/in")).toEqual({ problem: null });
    const [{ headers, body }] = received.splice(0) as [(typeof received)[0]];
    expect(body).toBe('{"a":"\u00e9"}');
    expect(headers).toMatchObject({
      "content-type": "application/json",
      "x-uterm-signature": `sha256=${createHmac("sha256", SIGNING.secret).update(body).digest("hex")}`,
    });
  });

  it("is not sent on to where the receiver says", async () => {
    expect(await post("/moved")).toEqual({ problem: "307" });
    expect(received.splice(0).map(({ url }) => url)).toEqual(["/moved"]);
  });
});
