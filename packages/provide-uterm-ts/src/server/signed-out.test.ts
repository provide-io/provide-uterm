//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is open ends with the sign-in that opened it, and whoever comes back with a new one goes on. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { anonymousPrincipal, encodeJwt, type ServerPrincipal } from "../serverauth/index.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, converse, serve } from "../testing/served.ts";
import { built, follow } from "../testing/sharing.ts";
import { type FakeSocket, joinWorker, settled } from "../testing/socket-harness.ts";
import { type LeaseStep, type SignIn, WITHDRAWN } from "../testing/withdrawn.ts";
import type { RouteCall } from "./feature.ts";
import { carryOver, outlasts } from "./lease-end.ts";
import { visitsOf } from "./open-doors.ts";
import { tunnelsOf } from "./tunnels.ts";
import type { Visit } from "./withdrawal.ts";

const { ends, leases, newer_sign_ins: NEWER } = WITHDRAWN;
const { event: LAST_WORD, ...SIGNED_OUT } = ends["signed out"];
const START = 1_700_000_000;
const SKEW_S = 15;
/** How long a sign-in here is good, with what the clocks may differ. */
const GOOD_S = 100 + SKEW_S;

interface Said {
  tenant_id?: string;
  roles?: string[];
}

/** A server on a clock that goes on with the timers, and people who sign in to it. */
async function world() {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  onTestFinished(() => void vi.useRealTimers());
  const from = performance.now();
  const now = () => START + (performance.now() - from) / 1000;
  const log = recording();
  const auth = { ...JWT_AUTH, clock_skew_seconds: SKEW_S };
  const session = { session_id: "s1", connector_type: "shell", owner: "ann", input_mode: "hijack" };
  const { server, app } = built(() => serve([session], { auth }, { now, logger: log.logger }));
  onTestFinished(() => visitsOf(app).closeAll());
  const worker = await joinWorker(server.hub, "s1", JWT_AUTH.worker_bearer_token);
  onTestFinished(() => worker.leave());
  worker.news();
  const signIn = (sub: string, { roles = ["admin"], ...more }: Said = {}) => {
    const issued = { iss: "provide-uterm", aud: "provide-uterm-server", iat: Math.floor(now()) };
    const claims = { ...issued, exp: issued.iat + 100, sub, roles, ...more };
    return { authorization: `Bearer ${encodeJwt(claims, JWT_SECRET)}` };
  };
  const wait = (seconds: number) => vi.advanceTimersByTimeAsync(seconds * 1000);
  /** Somebody's terminal. */
  async function terminal(headers: Record<string, string>): Promise<FakeSocket> {
    const socket = (await converse(server, "/ws/browser/s1/term", headers)) as FakeSocket;
    onTestFinished(() => socket.leave());
    await settled();
    return socket;
  }
  const lease = async (headers: Record<string, string>) =>
    (await ask(server, "POST", "/worker/s1/hijack/acquire", { lease_s: 3600 }, headers)).body.hijack_id as string;
  const isHeld = (hijackId: string) => server.hub.liveLease("s1", hijackId) !== undefined;
  const get = (path: string, headers: Record<string, string>) =>
    server.app.handle(new Request(`http://127.0.0.1${path}`, { headers }));
  return { server, app, worker, log, signIn, wait, terminal, lease, isHeld, get };
}

describe("the end of a sign-in", () => {
  it("closes a terminal to the second, with a code to come back after", async () => {
    const { signIn, wait, terminal } = await world();
    const socket = await terminal(signIn("ann"));
    await wait(GOOD_S - 1);
    expect(socket.closed).toBeUndefined();
    await wait(1);
    expect(socket.closed).toEqual(SIGNED_OUT);
  });

  it("leaves the hijack to whoever comes back with a new one", async () => {
    const { server, signIn, wait, terminal } = await world();
    const socket = await terminal(signIn("ann"));
    const token = socket.of("hello")[0]?.resume_token;
    await wait(GOOD_S - 5);
    await socket.say({ type: "hijack_request" });
    expect(server.hub.registry.get("s1")?.hijackOwner).toBeDefined();
    await wait(5);
    expect(socket.closed).toEqual(SIGNED_OUT);
    await socket.leave();
    const again = await terminal(signIn("ann"));
    await again.say({ type: "resume", token });
    await settled();
    expect(again.of("hello").at(-1)).toMatchObject({ resumed: true });
    expect(again.of("hijack_state").at(-1)).toMatchObject({ hijacked: true, owner: "me" });
  });

  it("is the last thing that a stream of events says", async () => {
    const { signIn, wait, get } = await world();
    const reading = (await get("/api/sessions/s1/events/stream", signIn("ann"))).text();
    await wait(GOOD_S);
    const said = (await reading).trim().split("\n\n");
    expect(JSON.parse((said.at(-1) as string).slice("data: ".length))).toEqual(LAST_WORD);
  });

  it("is what a request is answered that has waited for longer", async () => {
    const { signIn, wait, get } = await world();
    const headers = signIn("ann");
    await wait(GOOD_S - 5);
    const waiting = get("/api/sessions/s1/events/watch?timeout_ms=30000", headers);
    let isAnswered = false;
    void waiting.then(() => {
      isAnswered = true;
    });
    await wait(4);
    expect(isAnswered).toBe(false);
    await wait(1);
    const answer = await waiting;
    expect([answer.status, await answer.json()]).toEqual([401, { detail: "authentication required" }]);
  });

  it("leaves no timer behind for a request that was answered before", async () => {
    const { signIn, get } = await world();
    const before = vi.getTimerCount();
    expect((await get("/api/sessions/s1/snapshot", signIn("ann"))).status).toBe(200);
    expect(vi.getTimerCount()).toBe(before);
  });

  it("ends a terminal that a link would still open, and says that it is the sign-in", async () => {
    const { server, app, signIn, wait, terminal } = await world();
    const { controlInvite } = tunnelsOf(app).open("s1", { type: "terminal", ttlS: 3600, clientAddress: undefined });
    const { cookie } = (await follow(server, `/s/s1?invite=${controlInvite}`)).held;
    const socket = await terminal({ ...signIn("bob", { roles: ["viewer"] }), cookie });
    await wait(GOOD_S);
    expect(socket.closed).toEqual(SIGNED_OUT);
    // Who comes back without a new one has what the link gives.
    const again = await terminal({ cookie });
    expect(again.closed).toBeUndefined();
    await wait(GOOD_S);
    expect(again.closed).toBeUndefined();
  });
});

describe("a lease taken over HTTP", () => {
  it("is given back with the sign-in that took it, and the worker goes on", async () => {
    const { worker, log, signIn, wait, lease, isHeld } = await world();
    const hijackId = await lease(signIn("ann"));
    worker.news();
    await wait(GOOD_S - 1);
    expect(isHeld(hijackId)).toBe(true);
    await wait(1);
    expect(isHeld(hijackId)).toBe(false);
    expect(worker.news()).toMatchObject([{ type: "control", action: "resume" }]);
    expect(log.events("withdrawal_ended")).toEqual([{ session_id: "s1", door: "lease", code: 4401 }]);
  });

  it("is not used by a click where there is no console", async () => {
    const { server, signIn, wait, lease, isHeld } = await world();
    const hijackId = await lease(signIn("ann"));
    await wait(50);
    const click = `/worker/s1/hijack/${hijackId}/gui/click`;
    expect((await ask(server, "POST", click, { x: 1, y: 1 }, signIn("ann"))).status).toBe(404);
    await wait(GOOD_S - 50);
    expect(isHeld(hijackId)).toBe(false);
  });

  it("is judged at once by what it was carried over with", async () => {
    const { server, signIn, lease, isHeld } = await world();
    const hijackId = await lease(signIn("ann"));
    vi.spyOn(server.hub.authorization, "canDriveSession").mockResolvedValueOnce(true).mockResolvedValue(false);
    vi.spyOn(server.hub.authorization, "listening").mockReturnValue(server.hub.authorization);
    await vi.advanceTimersByTimeAsync(1000);
    await ask(server, "POST", `/worker/s1/hijack/${hijackId}/heartbeat`, { lease_s: 60 }, signIn("ann"));
    await vi.advanceTimersByTimeAsync(0);
    expect(isHeld(hijackId)).toBe(false);
  });

  const USES: [string, string, unknown][] = [
    ["a heartbeat", "heartbeat", { lease_s: 3600 }],
    ["a send", "send", { keys: "x" }],
    ["a step", "step", {}],
  ];

  it.each(USES)("lasts as long as the newest sign-in that it was used with, by %s", async (_what, verb, body) => {
    const { server, signIn, wait, lease, isHeld } = await world();
    const old = signIn("ann");
    const hijackId = await lease(old);
    const use = (headers: Record<string, string>) =>
      ask(server, "POST", `/worker/s1/hijack/${hijackId}/${verb}`, body, headers);
    await wait(50);
    expect((await use(signIn("ann"))).status).toBe(200);
    // One that is older takes nothing back.
    expect((await use(old)).status).toBe(200);
    await wait(GOOD_S - 1);
    expect(isHeld(hijackId)).toBe(true);
    await wait(1);
    expect(isHeld(hijackId)).toBe(false);
  });

  it("is not carried over by a send whose prompt does not come", async () => {
    const { server, signIn, wait, lease, isHeld } = await world();
    const hijackId = await lease(signIn("ann"));
    await wait(50);
    const body = { keys: "x", expect_prompt_id: "none", timeout_ms: 5000 };
    const sending = ask(server, "POST", `/worker/s1/hijack/${hijackId}/send`, body, signIn("ann"));
    await wait(6);
    expect((await sending).status).toBe(409);
    await wait(GOOD_S - 57);
    expect(isHeld(hijackId)).toBe(true);
    await wait(1);
    expect(isHeld(hijackId)).toBe(false);
  });

  it("is not carried over by another person", async () => {
    const { server, signIn, wait, lease, isHeld } = await world();
    const hijackId = await lease(signIn("ann"));
    await wait(50);
    const path = `/worker/s1/hijack/${hijackId}/heartbeat`;
    expect((await ask(server, "POST", path, { lease_s: 3600 }, signIn("eve"))).status).toBe(200);
    await wait(GOOD_S - 50);
    expect(isHeld(hijackId)).toBe(false);
  });

  it("is carried over by no use of another one, nor of one with its id elsewhere", async () => {
    const { app, signIn, lease } = await world();
    const hijackId = await lease(signIn("ann"));
    const { visitor } = visitsOf(app).of("s1")[0] as Visit;
    const { principal } = visitor;
    const uses = (worker_id: string, hijack_id: string) =>
      carryOver(app, {
        params: { worker_id, hijack_id },
        principal: { ...principal, signed_in_until: 2 * START },
      } as unknown as RouteCall);
    uses("s1", "another");
    uses("s2", hijackId);
    expect(visitsOf(app).of("s1")[0]?.visitor).toBe(visitor);
    uses("s1", hijackId);
    expect(visitsOf(app).of("s1")[0]?.visitor.principal.signed_in_until).toBe(2 * START);
  });

  it("of somebody whose sign-in has no end stays as it was", async () => {
    const { server, app, isHeld, signIn, lease, wait } = await world();
    const hijackId = await lease(signIn("ann"));
    const visit = visitsOf(app).of("s1")[0] as unknown as { visitor: { principal: Record<string, unknown> } };
    const { signed_in_until: _until, ...endless } = visit.visitor.principal;
    visit.visitor = { principal: endless };
    await ask(server, "POST", `/worker/s1/hijack/${hijackId}/heartbeat`, { lease_s: 3600 }, signIn("ann"));
    expect(visit.visitor.principal).toBe(endless);
    await wait(2 * GOOD_S);
    expect(isHeld(hijackId)).toBe(true);
  });
});

describe("a newer sign-in", () => {
  const as = ({ issuer, tenant, subject, good_until: until }: SignIn): ServerPrincipal => ({
    ...anonymousPrincipal(),
    subject_id: subject,
    tenant_id: tenant,
    claims: issuer === null ? {} : { iss: issuer },
    ...(until !== null && { signed_in_until: until }),
  });

  it.each(NEWER)("is one of the same person that ends later: $newer, $carries", ({ before, newer, carries }) => {
    expect(outlasts(as(newer), as(before))).toBe(carries);
  });

  /** The credentials of `by`. */
  function signIn(by: Exclude<LeaseStep["by"], null>): Record<string, string> {
    const issued = { iss: "provide-uterm", aud: "provide-uterm-server", iat: START, exp: START + by.ends_in_s };
    const claims = { ...issued, sub: by.subject, roles: [by.role], tenant_id: by.tenant };
    return { authorization: `Bearer ${encodeJwt(claims, JWT_SECRET)}` };
  }

  it.each(leases)("may carry a lease over: $name", async ({ steps }) => {
    const session = { session_id: "s1", connector_type: "shell", input_mode: "hijack" };
    const theirs = { ...session, visibility: "operator", owner: "alice", tenant_id: "acme" };
    const auth = { ...JWT_AUTH, clock_skew_seconds: 0 };
    const console = { target_id: "console", tenant_id: "acme", protocol: "memory", width: 9, height: 9 };
    const { server, app } = built(() => serve([theirs], { auth, graphical_targets: [console] }, { now: () => START }));
    onTestFinished(() => visitsOf(app).closeAll());
    const worker = await joinWorker(server.hub, "s1", JWT_AUTH.worker_bearer_token);
    onTestFinished(() => worker.leave());
    const { controlInvite } = tunnelsOf(app).open("s1", { type: "terminal", ttlS: 5000, clientAddress: undefined });
    const { cookie } = (await follow(server, `/s/s1?invite=${controlInvite}`)).held;
    const bodies: Record<string, object> = {
      acquire: { lease_s: 600 },
      heartbeat: { lease_s: 600 },
      send: { keys: "x" },
      step: {},
      "gui/click": { x: 1, y: 1 },
      "gui/click with no such button": { button: "x" },
      "gui/type": { text: "x" },
      "gui/key": { key_name: "Enter" },
      "gui/drag": { start_x: 1, start_y: 1, end_x: 2, end_y: 2 },
    };
    const root = signIn({ subject: "root", role: "admin", tenant: "acme", ends_in_s: 5000, link: null });
    expect((await ask(server, "POST", "/worker/s1/gui/attach", { target_id: "console" }, root)).status).toBe(200);
    let lease: Visit | undefined;
    let hijackId = "";
    for (const { how, by, status, lasts_s: lasts } of steps) {
      if (by === null) {
        tunnelsOf(app).end("s1");
      } else {
        const headers = signIn(by);
        if (by.link !== null && cookie !== undefined) {
          headers.cookie = cookie;
        }
        // What has no body reads.
        const body = bodies[how];
        const path = `${how === "acquire" ? "" : `${hijackId}/`}${how.replace(" with no such button", "")}`;
        const answer = await ask(server, body ? "POST" : "GET", `/worker/s1/hijack/${path}`, body, headers);
        expect(answer.status, how).toBe(status);
        if (how === "acquire") {
          hijackId = answer.body.hijack_id;
          [lease] = visitsOf(app).of("s1");
        }
      }
      await settled();
      const until = lease?.end === undefined ? lease?.visitor.principal.signed_in_until : undefined;
      expect(until === undefined ? null : until - START, how).toBe(lasts);
    }
  });
});
