//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a browser gets back that lost its connection, step for step as the reference has it. */

import { afterEach, describe, expect, it, vi } from "vitest";
import type { BrowserRole, InputMode } from "../../hub/index.ts";
import { loadGolden } from "../../testing/golden.ts";
import {
  type FakeSocket,
  joinBrowser,
  joinWorker,
  known,
  settled,
  WORKER_TOKEN,
} from "../../testing/socket-harness.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";

interface Step {
  browser?: string;
  do: "connect" | "leave" | "hijack" | "release" | "resume" | "recreate";
  role?: BrowserRole;
  session?: string;
  token_of?: string;
  worker: string[];
  answer?: Record<string, unknown> | null;
}

const { scenarios: SCENARIOS } = loadGolden<{ scenarios: { input_mode: InputMode; name: string; steps: Step[] }[] }>(
  "resumerights_golden.json",
);

/** A hub with a worker in `inputMode`. */
async function build(inputMode: InputMode, options: SessionHubOptions = {}) {
  const hub = new SessionHub({ workerToken: WORKER_TOKEN, ...options });
  const worker = await joinWorker(hub);
  await worker.say({ type: "worker_hello", input_mode: inputMode, protocol_version: 1 });
  worker.news();
  const orders = () => worker.news().flatMap((frame) => (frame.type === "control" ? [frame.action] : []));
  return { hub, worker, orders };
}

const tokenOf = (browser: FakeSocket) => browser.of("hello").at(-1)?.resume_token as string;

/** The second hello a browser got, as far as it says what the browser may. */
function answer(browser: FakeSocket): Record<string, unknown> | null {
  const [hello] = browser.of("hello").filter((frame) => frame.resumed === true);
  if (hello === undefined) {
    return null;
  }
  const { role, can_hijack, hijacked, hijacked_by_me } = hello;
  return { role, can_hijack, hijacked, hijacked_by_me };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("the reference's scenarios", () => {
  it.each(SCENARIOS)("$name ($input_mode)", async ({ input_mode, steps }) => {
    let made = 0;
    const { hub, worker, orders } = await build(input_mode, {
      mayResume: (kept) => made === 0 || kept.createdAt >= made,
    });
    const browsers = new Map<string, FakeSocket>();
    const tokens = new Map<string, string>();
    for (const step of steps) {
      const name = step.browser as string;
      const browser = browsers.get(name) as FakeSocket;
      if (step.do === "connect") {
        const joined = await joinBrowser(hub, { workerId: step.session ?? "w1", role: step.role as BrowserRole });
        browsers.set(name, joined);
        tokens.set(name, tokenOf(joined));
      } else if (step.do === "leave") {
        await browser.leave();
        browsers.delete(name);
      } else if (step.do === "hijack") {
        await browser.say({ type: "hijack_request" });
      } else if (step.do === "release") {
        await browser.say({ type: "hijack_release" });
      } else if (step.do === "recreate") {
        made = Date.now() / 1000 + 60;
      } else {
        browser.news();
        await browser.say({ type: "resume", token: tokens.get(step.token_of as string) });
        expect(answer(browser), JSON.stringify(step)).toEqual(step.answer);
      }
      expect(orders(), JSON.stringify(step)).toEqual(step.worker);
    }
    for (const socket of [...browsers.values(), worker]) {
      await socket.leave();
    }
  });
});

describe("a token", () => {
  it.each([{}, { token: "" }, { token: 7 }, { token: "nobody's" }])("that is none gets no answer: %j", async (sent) => {
    const { hub, worker } = await build("hijack");
    const browser = await joinBrowser(hub);
    browser.news();
    await browser.say({ type: "resume", ...sent });
    expect(browser.news()).toEqual([]);
    await browser.leave();
    await worker.leave();
  });

  it("is of no use in another session, and is not used up there", async () => {
    const { hub, worker } = await build("hijack");
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.leave();
    const elsewhere = await joinBrowser(hub, { workerId: "w2" });
    await elsewhere.say({ type: "resume", token });
    expect(answer(elsewhere)).toBeNull();
    const back = await joinBrowser(hub);
    await back.say({ type: "resume", token });
    expect(answer(back)).not.toBeNull();
    for (const socket of [elsewhere, back, worker]) {
      await socket.leave();
    }
  });

  it("is used up once, and answered with another", async () => {
    const { hub, worker } = await build("open");
    const lost = await joinBrowser(hub, { role: "operator" });
    const token = tokenOf(lost);
    await lost.leave();
    const both = [await joinBrowser(hub, { role: "operator" }), await joinBrowser(hub, { role: "operator" })];
    await Promise.all(both.map((browser) => browser.say({ type: "resume", token })));
    await settled();
    const answered = both.filter((browser) => answer(browser) !== null);
    expect(answered).toHaveLength(1);
    expect(tokenOf(answered[0] as FakeSocket)).not.toBe(token);
    for (const socket of [...both, worker]) {
      await socket.leave();
    }
  });

  it("gives a worker its orders back when it turns out to be used up", async () => {
    const { hub, worker, orders } = await build("hijack");
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.say({ type: "hijack_request" });
    await lost.leave();
    orders();
    const back = await joinBrowser(hub);
    vi.spyOn(hub.resume.store, "consume").mockResolvedValueOnce(undefined);
    await back.say({ type: "resume", token });
    expect(answer(back)).toBeNull();
    expect(orders()).toEqual(["pause", "resume"]);
    expect(hub.registry.get("w1")?.hijackOwner).toBeUndefined();
    await back.leave();
    await worker.leave();
  });

  it.each([
    { ok: true, restActive: true },
    { ok: false, restActive: false },
  ])("leaves the worker to whoever holds it by now: %j", async (released) => {
    const { hub, worker, orders } = await build("hijack");
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.say({ type: "hijack_request" });
    await lost.leave();
    orders();
    const back = await joinBrowser(hub);
    vi.spyOn(hub.lease, "tryReleaseWs").mockResolvedValueOnce(released);
    vi.spyOn(hub.resume.store, "consume").mockResolvedValueOnce(undefined);
    await back.say({ type: "resume", token });
    expect(orders()).toEqual(["pause"]);
    await back.leave();
    await worker.leave();
  });

  it("is still good when there is no other to give for it", async () => {
    const { hub, worker } = await build("open");
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.leave();
    const first = await joinBrowser(hub);
    vi.spyOn(hub.resume.store, "create").mockRejectedValueOnce(new Error("store is down"));
    await first.say({ type: "resume", token });
    await expect(first.leave()).rejects.toThrow("store is down");
    const second = await joinBrowser(hub);
    vi.spyOn(hub.resume.store, "consume").mockRejectedValueOnce(new Error("store is down"));
    vi.spyOn(hub.resume.store, "revoke").mockRejectedValueOnce(new Error("so it is"));
    await second.say({ type: "resume", token });
    await expect(second.leave()).rejects.toThrow("store is down");
    const third = await joinBrowser(hub);
    await third.say({ type: "resume", token });
    expect(answer(third)).not.toBeNull();
    await third.leave();
    await worker.leave();
  });

  it("does not bring a hijack back to a worker that is gone", async () => {
    const { hub, worker } = await build("hijack");
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.say({ type: "hijack_request" });
    await lost.leave();
    const back = await joinBrowser(hub);
    worker.broken = true;
    await back.say({ type: "resume", token });
    expect(answer(back)).toBeNull();
    expect(hub.registry.get("w1")?.hijackOwner).toBeUndefined();
    await back.leave();
    await worker.leave();
  });

  it.each([true, false])("gives the role back although another holds the worker: %s", async (allowed) => {
    const { hub, worker } = await build("hijack", { allowStaleOwnerRoleResume: allowed });
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.say({ type: "hijack_request" });
    await lost.leave();
    const holder = await joinBrowser(hub, { principal: known("bob", ["admin"]) });
    await holder.say({ type: "hijack_request" });
    const back = await joinBrowser(hub);
    await back.say({ type: "resume", token });
    expect(answer(back)).toEqual(
      allowed ? { role: "admin", can_hijack: true, hijacked: true, hijacked_by_me: false } : null,
    );
    for (const socket of [holder, back, worker]) {
      await socket.leave();
    }
  });

  it("waits for the connection that had it, but not for ever", async () => {
    const { hub, worker } = await build("open");
    const still = await joinBrowser(hub);
    const back = await joinBrowser(hub);
    vi.spyOn(hub.resume, "ready").mockResolvedValueOnce(false);
    await back.say({ type: "resume", token: tokenOf(still) });
    expect(answer(back)).not.toBeNull();
    for (const socket of [still, back, worker]) {
      await socket.leave();
    }
  });
});
