//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The Worker as it is deployed, in a workerd of this machine.
 *
 * What the unit tests take for granted is what is looked at here: that the
 * bundle starts, that a socket goes from the Worker to its object, and that a
 * session outlives the runtime it is in. Run with `npm run test:workerd`.
 */

import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { SCREEN_QUESTION_PREFIX } from "../../bridge/contracts.ts";
import { ORIGIN, tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { LocalWorkerd, type Peer } from "./local-workerd.ts";

/** A lease that is longer than it takes an object to fall asleep. */
const BRIEF_LEASE_S = 20;

let app: LocalWorkerd;
beforeAll(async () => {
  app = await LocalWorkerd.start();
});
afterAll(async () => await app?.stop());

const admin = async (subject = "admin-1") => ({ token: await tokenFor(subject, ["admin"]) });
const viewer = async () => ({ token: await tokenFor("viewer-1", ["viewer"]) });
/** Say that a session is for everybody, which it is not until somebody does. */
const share = async (id: string): Promise<void> => {
  const call = { method: "PATCH", body: { visibility: "public" }, ...(await admin()) };
  expect((await app.ask(`/api/sessions/${id}`, call)).status).toBe(200);
};
const workerOf = async (id: string): Promise<Peer> => await app.worker(id);
const browserOf = async (id: string, who: { token: string }): Promise<Peer> =>
  await app.connect(`/ws/browser/${id}/term`, who);

describe("the deployment", () => {
  it("answers, with its security headers", async () => {
    const response = await app.ask("/api/health");
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ ok: true, environment: "production" });
    expect(response.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(response.headers.get("Content-Security-Policy")).toContain("default-src");
  });

  it("lets nobody in who does not say who they are", async () => {
    expect((await app.ask("/api/sessions")).status).toBe(401);
    expect((await app.ask("/api/sessions", { token: "x.y.z" })).status).toBe(401);
    expect(await app.upgrade("/ws/worker/w0/term")).toBe(403);
    expect(await app.upgrade("/ws/worker/w0/term", { token: "another-token" })).toBe(403);
    expect(await app.upgrade("/ws/raw/w0/term", await admin())).toBe(403);
    expect(await app.upgrade("/ws/browser/w0/term")).toBe(401);
    expect(await app.upgrade("/ws/browser/w0/term", { token: WORKER_TOKEN })).toBe(401);
    expect(
      await app.upgrade("/ws/browser/w0/term", { ...(await admin()), headers: { Origin: `${ORIGIN}.evil` } }),
    ).toBe(403);
    expect((await app.ask("/ws/browser/w0/term", await admin())).status).toBe(404);
  });
});

describe("a stranger", () => {
  /** What somebody may make up who wants to have an object started. */
  const madeUp = async (edge: LocalWorkerd, id: string): Promise<(number | Peer)[]> => {
    const cookie = { headers: { Cookie: `uterm_tunnel_${id}=made-up` } };
    const upgrades = [];
    for (const kind of ["/ws/worker/ID/term", "/ws/raw/ID/term", "/ws/browser/ID/term", "/tunnel/ID"]) {
      const path = kind.replace("ID", id);
      upgrades.push(await edge.upgrade(path), await edge.upgrade(path, { token: "made-up" }));
      upgrades.push(await edge.upgrade(path, cookie));
    }
    const asked = [];
    for (const [method, path] of [
      ["GET", `/api/sessions/${id}`],
      ["DELETE", `/api/sessions/${id}`],
      ["GET", `/api/sessions/${id}/events`],
      ["GET", `/api/sessions/${id}/events/watch`],
      ["POST", `/worker/${id}/hijack/acquire`],
      ["GET", `/worker/${id}/sse`],
      ["GET", `/s/${id}?invite=made-up`],
    ] as const) {
      for (const shown of [{}, { token: "made-up" }, cookie]) {
        asked.push((await edge.ask(path, { method, ...shown })).status);
      }
    }
    return [...upgrades, ...asked];
  };

  it("starts no object, whether there is a session or not", async () => {
    const edge = await LocalWorkerd.start();
    const refused = async (id: string): Promise<void> => {
      for (const status of await madeUp(edge, id)) {
        expect([401, 403, 404]).toContain(status);
      }
      expect(await edge.objects()).toBe(0);
    };
    try {
      await refused("nowhere");
      // One that is there: somebody made it, and nobody has asked it anything.
      const made = await edge.ask("/api/connect", {
        method: "POST",
        body: { connector_type: "shell" },
        ...(await admin()),
      });
      expect(made.status).toBe(200);
      const { session_id } = (await made.json()) as { session_id: string };
      await refused(session_id);
      // Those that are started do count.
      expect((await edge.ask(`/api/sessions/${session_id}`, await admin())).status).toBe(200);
      expect(await edge.objects()).toBe(1);
    } finally {
      await edge.stop();
    }
  });
});

describe("a session", () => {
  it("is an admin's only until somebody says what it is", async () => {
    const worker = await workerOf("w0");
    expect(await app.upgrade("/ws/browser/w0/term", await viewer())).toBe(404);
    await browserOf("w0", await admin());
    await share("w0");
    await browserOf("w0", await viewer());
    expect(await worker.close()).toMatchObject({ code: 1000 });
  });

  it("belongs to the tenant of its maker, and shows others no more than the screen", async () => {
    const of = async (tenant: string, role = "admin") => ({
      token: await tokenFor(`${role}-1`, [role], { tenant_id: tenant }),
    });
    const asked = { method: "POST", body: { connector_type: "shell" }, ...(await of("acme", "operator")) };
    const { session_id: id, tenant_id } = (await (await app.ask("/api/connect", asked)).json()) as {
      session_id: string;
      tenant_id: string;
    };
    expect(tenant_id).toBe("acme");
    const statuses = async (path: string) => [
      (await app.ask(path, await of("acme"))).status,
      (await app.ask(path, await of("globex"))).status,
      (await app.ask(path, await admin())).status,
    ];
    expect(await statuses(`/api/sessions/${id}`)).toEqual([200, 404, 200]);
    expect(await (await app.ask("/api/sessions", await of("globex"))).text()).not.toContain(id);

    const shared = { method: "PATCH", body: { visibility: "public" }, ...(await of("acme")) };
    expect((await app.ask(`/api/sessions/${id}`, shared)).status).toBe(200);
    const worker = await workerOf(id);
    const outsider = await browserOf(id, await of("globex"));
    expect(await outsider.next("hello")).toMatchObject({ role: "viewer" });
    worker.say({ type: "snapshot", screen: "seen" });
    expect(await outsider.next("snapshot")).toMatchObject({ screen: "seen" });
    expect(await (await app.ask(`/api/sessions/${id}`, await of("globex"))).json()).toMatchObject({
      owner: null,
      tenant_id: null,
    });
    expect(await statuses(`/api/sessions/${id}/recording`)).toEqual([200, 403, 200]);
    await outsider.close();
    await worker.close();
  });

  it("is made from 2 MiB at most", async () => {
    const connect = async (size: number) =>
      (await app.ask("/api/connect", { method: "POST", body: { display_name: "x".repeat(size) }, ...(await admin()) }))
        .status;
    expect(await connect(2_097_000)).toBe(200);
    expect(await connect(2_097_152)).toBe(413);
    // The proxy of `wrangler dev` finds its connection closed after a body that
    // was not read to its end, and asks again for a GET only.
    expect((await app.ask("/api/health")).status).toBe(200);
  });

  it("is made, and is its maker's", async () => {
    const ann = { token: await tokenFor("ann", ["operator"]) };
    const response = await app.ask("/api/connect", {
      method: "POST",
      body: { display_name: "mine" },
      ...ann,
    });
    const made = (await response.json()) as { session_id: string };
    expect(made).toMatchObject({ display_name: "mine", owner: "ann", visibility: "private" });
    const seenBy = async (who: { token: string }) =>
      ((await (await app.ask("/api/sessions", who)).json()) as Array<{ session_id: string }>).map((s) => s.session_id);
    const other = { token: await tokenFor("viewer-2", ["viewer"]) };
    expect(await seenBy(ann)).toContain(made.session_id);
    expect(await seenBy(other)).not.toContain(made.session_id);
    expect(await app.upgrade(`/ws/browser/${made.session_id}/term`, other)).toBe(403);
    const own = await browserOf(made.session_id, ann);
    expect(await own.next("hello")).toMatchObject({ role: "operator", worker_online: false });
  });

  it("goes from its worker to who is watching, and back from who drives", async () => {
    await share("w1");
    const worker = await workerOf("w1");
    const browser = await browserOf("w1", await admin());
    expect(await browser.next("hello")).toMatchObject({ worker_id: "w1", worker_online: true, can_hijack: true });
    expect(await browser.next("hijack_state")).toMatchObject({ hijacked: false });
    const watching = await browserOf("w1", await viewer());
    expect(await watching.next("hello")).toMatchObject({ role: "viewer", can_hijack: false });
    const raw = await app.connect("/ws/raw/w1/term", { token: WORKER_TOKEN });

    worker.say("\u001b[1mh\u00e9llo\u001b[0m");
    for (const peer of [browser, watching, raw]) {
      expect(await peer.next("term")).toEqual({ type: "term", data: "\u001b[1mh\u00e9llo\u001b[0m" });
    }
    browser.say("too early");
    expect(await browser.next("error")).toMatchObject({ message: "not_hijacked" });
    browser.say({ type: "hijack_request" });
    expect(await worker.next("control")).toMatchObject({ action: "pause", owner: "browser", lease_s: 60 });
    expect(await browser.next("hijack_state")).toMatchObject({ hijacked: true, owner: "me" });
    expect(await watching.next("hijack_state")).toMatchObject({ hijacked: true, owner: "other" });
    browser.say("ls\r");
    expect(await worker.next("term")).toMatchObject({ data: "ls\r" });
    watching.say("rm\r");
    expect(await watching.next("error")).toMatchObject({ message: "not_owner" });

    expect(await browser.close()).toMatchObject({ code: 1000 });
    expect(await worker.next("control")).toMatchObject({ action: "resume", owner: "browser_disconnected" });
    expect(await watching.next("hijack_state")).toMatchObject({ hijacked: false });
    expect(await worker.close()).toMatchObject({ code: 1000 });
    expect(await watching.next("worker_disconnected")).toMatchObject({ worker_id: "w1" });
  });

  it("has one worker", async () => {
    const first = await workerOf("w2");
    const second = await workerOf("w2");
    expect(await first.gone()).toEqual({ code: 4409, reason: "another connection of this worker took over" });
    const browser = await browserOf("w2", await admin());
    second.say("still here");
    expect(await browser.next("term")).toMatchObject({ data: "still here" });
  });

  it("is given back to who comes back to it", async () => {
    const worker = await workerOf("w3");
    worker.say({ type: "snapshot", screen: "$ ", ts: 1 });
    const before = await browserOf("w3", await admin());
    const { resume_token: token } = await before.next("hello");
    // It was asked for a screen for everybody when it arrived, which is another question.
    const answer = async (screen: string) => {
      let id: unknown;
      while (!String(id).startsWith(SCREEN_QUESTION_PREFIX)) {
        id = (await worker.next("snapshot_req")).req_id;
      }
      worker.say({ type: "snapshot", screen, ts: 2, req_id: id });
    };
    await answer("$ ");
    before.say({ type: "hijack_request" });
    await worker.next("control");
    before.drop();
    expect(await worker.next("control")).toMatchObject({ action: "resume" });
    const after = await browserOf("w3", await admin());
    await after.next("hello");
    // The last screen at once, and then the one that the worker is asked for.
    expect(await after.next("snapshot")).toMatchObject({ screen: "$ " });
    await answer("$ ls");
    expect(await after.next("snapshot")).toMatchObject({ screen: "$ ls" });
    after.say({ type: "resume", token });
    expect(await after.next("hello")).toMatchObject({ resumed: true, can_hijack: true });
    expect(await after.next("hijack_state")).toMatchObject({ hijacked: true, owner: "me" });
    expect(await worker.next("control")).toMatchObject({ action: "pause" });
  });

  it("goes on with its sockets after workerd has put it away", async () => {
    const worker = await workerOf("w4");
    const browser = await browserOf("w4", await admin());
    const raw = await app.connect("/ws/raw/w4/term", { token: WORKER_TOKEN });
    browser.say({ type: "hijack_request" });
    expect(await worker.next("control")).toMatchObject({ action: "pause" });
    browser.say({ type: "ping" });
    const before = await browser.next("heartbeat");
    expect(before).toMatchObject({ runtime_activation_seq: 1 });

    await app.asleep();

    browser.say("pwd\r");
    expect(await worker.next("term")).toMatchObject({ data: "pwd\r" });
    worker.say("/root\r\n");
    expect(await browser.next("term")).toMatchObject({ data: "/root\r\n" });
    expect(await raw.next("term")).toMatchObject({ data: "/root\r\n" });
    browser.say({ type: "ping" });
    const after = await browser.next("heartbeat");
    // Or it was in memory all along, and nothing was looked at here.
    expect(after).toMatchObject({ runtime_activation_seq: 2 });
    expect(after.runtime_incarnation).not.toBe(before.runtime_incarnation);
    browser.say({ type: "hijack_release" });
    expect(await worker.next("control")).toMatchObject({ action: "resume", owner: "browser" });
  });
});

describe("a lease that runs out", () => {
  let brief: LocalWorkerd;
  beforeAll(async () => {
    brief = await LocalWorkerd.start({ HIJACK_LEASE_S: String(BRIEF_LEASE_S) });
  });
  afterAll(async () => await brief?.stop());

  it("is ended by the alarm, in a runtime that was started for it", async () => {
    const worker = await brief.worker("w5");
    const browser = await brief.connect("/ws/browser/w5/term", await admin());
    await browser.next("hijack_state");
    browser.say({ type: "hijack_request" });
    expect(await worker.next("control")).toMatchObject({ action: "pause", lease_s: BRIEF_LEASE_S });
    expect(await browser.next("hijack_state")).toMatchObject({ hijacked: true });
    await brief.asleep();
    expect(await worker.next("control", BRIEF_LEASE_S * 1000)).toMatchObject({
      action: "resume",
      owner: "lease_expired",
    });
    expect(await browser.next("hijack_state")).toMatchObject({ hijacked: false });
    browser.say({ type: "ping" });
    expect(await browser.next("heartbeat")).toMatchObject({ runtime_activation_seq: 2 });
  });
});
