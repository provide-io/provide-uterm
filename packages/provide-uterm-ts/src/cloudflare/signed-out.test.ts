//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a sign-in opened ends with it, and what a tunnel's agent has with its token, by the corpus `withdrawn`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { type Deployment, ORIGIN, request, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import {
  changeLinks,
  come,
  deployment,
  fateOf,
  golden,
  hibernate,
  LINKS,
  NOW,
  SIGNED_IN_S,
  shown,
  TOKENS,
} from "../testing/cf-withdrawal.ts";
import { must } from "../testing/golden.ts";
import { hashToken } from "../tunnel/token-hash.ts";
import { attachNote, defaultConfig, KV_REFRESH_S, type Principal } from "./index.ts";
import { decodeJwt } from "./jwt-verify.ts";
import { isRenewal } from "./withdrawal.ts";

/** By how much the clocks may differ here. */
const SKEW_S = 30;

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date", "performance"], now: NOW * 1000 });
  await stubWorkerd();
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const wait = (seconds: number): void => void vi.advanceTimersByTime(seconds * 1000);
const saying = (name: string) => {
  const { code, reason } = must(golden.ends[name], name);
  return [{ code, reason }];
};
const SIGNED_OUT = saying("signed out");

/** Have the alarm go off that was set, at the moment that it was set to. */
async function ringInTime(app: Deployment): Promise<void> {
  vi.setSystemTime(app.ctx.alarmAt as number);
  await app.ring();
}

/** The sign-in of somebody, which ends in so many seconds. */
async function signIn(subject: string, role: string, tenant: string, endsInS: number): Promise<string> {
  return await tokenFor(subject, [role], { tenant_id: tenant, exp: Date.now() / 1000 + endsInS - SKEW_S });
}

describe("a sign-in", () => {
  it.each(golden.sign_ins)("with exp $exp and $clock_skew_seconds s to spare is good until then", async (row) => {
    const jwt = { ...defaultConfig().jwt, jwks_url: "https://idp/jwks", clock_skew_seconds: row.clock_skew_seconds };
    const at = async (now: number): Promise<Principal> =>
      await decodeJwt("a.b.c", jwt, { verify: async () => ({ sub: "ann", exp: row.exp }), now });
    const until = row.good_until ?? undefined;
    expect((await at(NOW - 1)).signedInUntil).toBe(until);
    if (until !== undefined) {
      expect(await at(until - 0.001)).toMatchObject({ subjectId: "ann" });
      // What was opened with it ends now, and it opens nothing more.
      await expect(at(until)).rejects.toThrow("token has expired");
    }
  });

  it.each([
    ["https://idp", "https://idp"],
    [5, undefined],
    [undefined, undefined],
  ])("says who issued it, if that is text: %s", async (iss, issuer) => {
    const jwt = { ...defaultConfig().jwt, jwks_url: "https://idp/jwks" };
    const verify = async () => ({ sub: "ann", exp: NOW + 1, iss });
    expect((await decodeJwt("a.b.c", jwt, { verify, now: NOW })).issuer).toBe(issuer);
  });

  it.each(golden.newer_sign_ins)("of $newer.subject carries over or not: $carries", ({ before, newer, carries }) => {
    const [one, other] = [before, newer].map(({ issuer, tenant, subject, good_until: until }) => ({
      ...{ subjectId: subject, roles: ["admin"], tenantId: tenant ?? undefined },
      ...{ issuer: issuer ?? undefined, signedInUntil: until ?? undefined },
    }));
    expect(isRenewal(one, other)).toBe(carries);
    expect([isRenewal(undefined, other), isRenewal(one, undefined)]).toEqual([false, false]);
  });

  it("that lasts for longer than an alarm can be set is no reason to refuse somebody", async () => {
    const app = deployment();
    const token = await tokenFor("ann", ["admin"], { tenant_id: "acme", exp: 2 ** 52 });
    await app.connect("/ws/browser/s1/term", { token });
    expect(app.ctx.alarmAt).toBe(Date.UTC(2200, 0));
  });
});

describe("a terminal", () => {
  it.each([false, true])("ends with the sign-in, also with a link that is good (after a sleep: %s)", async (sleeps) => {
    const app = deployment({ expires_at: undefined });
    let sockets: Record<string, FakeSocket> = {
      alice: await come(app, "alice"),
      "bob, with a link": await come(app, "bob", "drive"),
      "a guest": await come(app, "nobody", "drive"),
    };
    expect(app.ctx.alarmAt).toBe((NOW + SIGNED_IN_S) * 1000);
    sockets = sleeps ? hibernate(app, sockets) : sockets;
    const fates = () => Object.fromEntries(Object.entries(sockets).map(([name, socket]) => [name, fateOf(socket)]));
    wait(SIGNED_IN_S - 1);
    await app.ring();
    expect(fates()).toEqual({ alice: "stays", "bob, with a link": "stays", "a guest": "stays" });
    await ringInTime(app);
    expect(fates()).toEqual({ alice: SIGNED_OUT, "bob, with a link": SIGNED_OUT, "a guest": "stays" });
    expect(app.ctx.alarmAt).toBeUndefined();
  });

  it("does not open with the sign-in that has ended, and leaves its hijack to a new one", async () => {
    const app = deployment();
    const worker = await app.worker();
    const token = await signIn("boss", "admin", "acme", 100);
    const socket = await app.connect("/ws/browser/s1/term", { token });
    const resume = String(socket.take()[0]?.resume_token);
    wait(90);
    await app.say(socket, { type: "hijack_request" });
    worker.take();
    wait(10);
    await app.ring();
    expect(fateOf(socket)).toEqual(SIGNED_OUT);
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume" }]);
    expect((await app.upgrade("/ws/browser/s1/term", { token })).status).toBe(401);
    const again = await come(app, "an admin of the tenant");
    again.take();
    worker.take();
    await app.say(again, { type: "resume", token: resume });
    expect(again.take()).toMatchObject(
      expect.arrayContaining([expect.objectContaining({ type: "hello", resumed: true })]),
    );
    expect(worker.take()).toMatchObject([{ type: "control", action: "pause" }]);
  });
});

describe("a lease", () => {
  const isHeld = async (app: Deployment): Promise<unknown> =>
    ((await (await app.ask("/api/sessions/s1", await shown("alice", null))).json()) as { hijacked: unknown }).hijacked;

  /** What the reference answers otherwise, for here a lease is only for whoever took it. */
  const statusHere = (scenario: string, step: number, status: number | undefined): number | undefined =>
    status === 200 && step > 0 && ["another person", "somebody of the same name in another tenant"].includes(scenario)
      ? 409
      : status;
  /** What there is to do with a lease here: no session has a graphical console. */
  const leases = golden.leases
    .map(({ name, steps }) => ({ name, steps: steps.filter(({ how }) => !how.startsWith("gui/")) }))
    .filter(({ steps }) => steps.length > 1);

  it.each(leases)("lasts as long as the newest sign-in of whoever took it: $name", async ({ name, steps }) => {
    const app = deployment({ expires_at: undefined });
    await app.worker();
    let hijackId = "";
    let lasts: number | null = null;
    for (const [index, { how, by, status, lasts_s: lastsS }] of steps.entries()) {
      if (by === null) {
        await changeLinks(app);
      } else {
        const isRead = how.startsWith("snapshot") || how === "events";
        const response = await app.ask(`/worker/s1/hijack/${how === "acquire" ? how : `${hijackId}/${how}`}`, {
          ...(isRead ? {} : { method: "POST", body: how === "send" ? { keys: "x" } : { lease_s: 3600 } }),
          token: await signIn(by.subject, by.role, by.tenant, by.ends_in_s),
          headers: by.link === null ? {} : { Cookie: `uterm_tunnel_s1=${TOKENS[by.link]}` },
        });
        expect([how, response.status]).toEqual([how, statusHere(name, index, status)]);
        hijackId ||= ((await response.json()) as { hijack_id: string }).hijack_id;
      }
      lasts = lastsS;
      expect(await isHeld(app)).toBe(lasts !== null);
    }
    if (lasts === null) {
      return;
    }
    hibernate(app, {});
    wait(lasts - 1);
    await app.ring();
    expect(await isHeld(app)).toBe(true);
    wait(1);
    await app.ring();
    expect(await isHeld(app)).toBe(false);
  });

  it("ends to the second, also when the alarm went off before", async () => {
    const app = deployment();
    await app.worker();
    const asked = { method: "POST", body: { lease_s: 3600 } };
    await app.ask("/worker/s1/hijack/acquire", { ...asked, token: await signIn("boss", "admin", "acme", 100) });
    await ringInTime(app);
    expect(Date.now() / 1000).toBeLessThan(NOW + 99);
    expect(await isHeld(app)).toBe(true);
    await ringInTime(app);
    expect(Date.now() / 1000).toBe(NOW + 100);
    expect(await isHeld(app)).toBe(false);
  });

  it("goes on when it is not known who took it, for as long as it is used", async () => {
    const app = deployment();
    await app.worker();
    const token = await signIn("boss", "admin", "acme", 100);
    const asked = { method: "POST", token, body: { lease_s: 3600 } };
    const taken = await app.ask("/worker/s1/hijack/acquire", asked);
    const { hijack_id: id } = (await taken.json()) as { hijack_id: string };
    app.store.saveTunnelInviteState("s1", {});
    expect((await app.ask(`/worker/s1/hijack/${id}/heartbeat`, asked)).status).toBe(200);
    expect(await isHeld(app)).toBe(true);
  });

  it("is carried over while a send still waits for its prompt", async () => {
    const app = deployment();
    const worker = await app.worker();
    const take = { method: "POST", token: await signIn("boss", "admin", "acme", 100), body: { lease_s: 3600 } };
    const { hijack_id: id } = (await (await app.ask("/worker/s1/hijack/acquire", take)).json()) as {
      hijack_id: string;
    };
    const asked = {
      method: "POST",
      token: await signIn("boss", "admin", "acme", 200),
      body: { keys: "x", expect_prompt_id: "none", timeout_ms: 100 },
    };
    worker.take();
    wait(99);
    const sending = app.ask(`/worker/s1/hijack/${id}/send`, asked);
    while (!worker.takeTypes().includes("snapshot_req")) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    // It has begun, and goes on while the first sign-in ends.
    wait(1);
    await app.ring();
    expect((await sending).status).toBe(409);
    expect(await isHeld(app)).toBe(true);
  });

  /** Ask for something, and have the session changed before all of it was sent. */
  async function meanwhile(app: Deployment, path: string, headers: Headers, change: () => Promise<void>) {
    const body = new ReadableStream<Uint8Array>(
      {
        async pull(controller) {
          await change();
          controller.close();
        },
      },
      { highWaterMark: 0 },
    );
    const response = await app.runtime.fetch(
      new Request(`${ORIGIN}${path}`, { method: "POST", headers, body, duplex: "half" } as RequestInit),
    );
    await app.ctx.settle();
    return response;
  }

  it("is not granted by a sign-in that ended meanwhile", async () => {
    const app = deployment();
    const worker = await app.worker();
    worker.take();
    const { headers } = request("/", { token: await signIn("boss", "admin", "acme", 100) });
    const refusal = await meanwhile(app, "/worker/s1/hijack/acquire", headers, async () => wait(100));
    expect([refusal.status, await refusal.json()]).toEqual([401, { error: "authentication required" }]);
    expect(worker.take()).toEqual([]);
  });

  it("is not carried over to a sign-in that has less than the first by the time it counts", async () => {
    const app = deployment();
    await app.worker();
    const take = { method: "POST", token: await signIn("bob", "admin", "acme", 100), body: { lease_s: 3600 } };
    const { hijack_id: id } = (await (await app.ask("/worker/s1/hijack/acquire", take)).json()) as {
      hijack_id: string;
    };
    const newer = request("/", {
      token: await signIn("bob", "operator", "acme", 200),
      headers: { Cookie: `uterm_tunnel_s1=${TOKENS.drive}` },
    });
    const beat = await meanwhile(app, `/worker/s1/hijack/${id}/heartbeat`, newer.headers, () => changeLinks(app));
    expect(beat.status).toBe(200);
    app.register({ ...golden.sessions["of the operators"], credentials_at: NOW });
    await app.ring();
    expect(await isHeld(app)).toBe(true);
    wait(100);
    await app.ring();
    expect(await isHeld(app)).toBe(false);
  });
});

describe("a worker", () => {
  const tokenOf = (cameWith: string): string => (cameWith === "tunnel" ? "run" : WORKER_TOKEN);
  const PATHS = ["/tunnel/s1", "/ws/worker/s1/term", "/ws/raw/s1"];
  const HOME = "192.0.2.7";
  /** What the registry has of a tunnel. */
  const entryOf = (tokens: (typeof golden.agents)[number]["tokens"]) => ({
    ...must(golden.sessions["of the operators"], "a session"),
    worker_token_hash: tokens && hashToken(tokens.worker),
    issued_ip: tokens?.issued_to ?? null,
    expires_at: tokens?.expires_in_s === undefined ? undefined : NOW + 1 + tokens.expires_in_s,
  });

  it.each(golden.agents)("that came with the token of $came_with, when this is so: $change", async (row) => {
    for (const path of PATHS) {
      for (const sleeps of [false, true]) {
        const app = deployment();
        const asked = { token: tokenOf(row.came_with), headers: { "CF-Connecting-IP": HOME } };
        (app.env as Record<string, unknown>).TUNNEL_IP_BINDING = "true";
        app.evict();
        app.register(entryOf({ worker: "run" }));
        let agent = await app.connect(path, asked);
        const watcher = await come(app, "alice");
        watcher.take();
        agent = sleeps ? (hibernate(app, { agent }).agent as FakeSocket) : agent;
        // A little later than the moment when a token ends, at which it is still good.
        wait(1.001);
        app.register(entryOf(row.tokens));
        if (row.as !== null) {
          await changeLinks(app);
        }
        wait(KV_REFRESH_S);
        vi.setSystemTime((NOW + 1.001) * 1000);
        await app.ring();
        expect([path, fateOf(agent)]).toEqual([path, row.as === null ? "stays" : saying(row.as)]);
        if (row.as !== null && path !== "/ws/raw/s1" && !sleeps) {
          expect(watcher.takeTypes()).toContain("worker_disconnected");
        }
        const status = (await app.upgrade(path, asked)).status;
        expect([path, status]).toEqual([path, row.let_in ? 101 : 403]);
      }
    }
  });

  it("stays while the registry does not answer, and goes when that has other tokens", async () => {
    const app = deployment();
    app.register(entryOf({ worker: "run" }));
    const { agent } = hibernate(app, { agent: await app.connect("/tunnel/s1", { token: "run" }) });
    app.kv.broken = true;
    wait(KV_REFRESH_S);
    await app.ring();
    expect(fateOf(agent as FakeSocket)).toBe("stays");
    app.kv.broken = false;
    app.register(entryOf({ worker: "another" }));
    wait(KV_REFRESH_S);
    await app.ring();
    expect(fateOf(agent as FakeSocket)).toEqual(saying("tunnel"));
  });

  it("of whom it is not known what they came with stays", async () => {
    const app = deployment(LINKS);
    const worker = await app.worker();
    attachNote(worker, "visitor", null);
    await changeLinks(app);
    expect(fateOf(worker)).toBe("stays");
  });
});
