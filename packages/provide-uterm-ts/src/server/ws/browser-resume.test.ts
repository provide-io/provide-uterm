//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a browser gets back that lost its connection, step for step as the reference has it. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SqliteControlPlane } from "../../controlplane/index.ts";
import type { BrowserRole, InputMode } from "../../hub/index.ts";
import { anonymousPrincipal, hashToken, type ServerPrincipal } from "../../serverauth/index.ts";
import { loadGolden, must } from "../../testing/golden.ts";
import { recording } from "../../testing/recording-logger.ts";
import {
  type FakeSocket,
  joinBrowser,
  joinWorker,
  known,
  settled,
  WORKER_TOKEN,
} from "../../testing/socket-harness.ts";
import { ControlPlaneResumeStore } from "../resume-store.ts";
import { terminalStanding } from "../session-access.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";
import { SessionRegistry } from "../session-registry.ts";
import { sessionDefinitionFrom } from "../session-status.ts";
import { holding, linkHolder } from "../share-link.ts";
import { resumesInto } from "../terminal-sockets.ts";
import { holderOf } from "./browser-peer.ts";

interface Step {
  browser?: string;
  do: "connect" | "leave" | "hijack" | "release" | "resume" | "recreate" | "rotate" | "restart";
  role?: BrowserRole;
  person?: string | null;
  tenant?: string;
  link?: "share" | "control";
  session?: string;
  token?: unknown;
  token_of?: string;
  worker?: string[];
  answer?: Record<string, unknown> | null;
}

interface Scenario {
  input_mode: InputMode;
  name: string;
  steps: Step[];
}

/** Who had a token, or shows it. */
interface Who {
  issuer?: string;
  tenant?: string;
  subject?: string;
  link?: string;
}

const {
  scenarios: SCENARIOS,
  restarts: RESTARTS,
  holders: HOLDERS,
} = loadGolden<{ scenarios: Scenario[]; restarts: Scenario[]; holders: { had: Who; shows: Who; same: boolean }[] }>(
  "resumerights_golden.json",
);

/** A hub with a worker in `inputMode`. */
async function build(inputMode: InputMode, options: SessionHubOptions = {}, workerId = "w1") {
  const hub = new SessionHub({ workerToken: WORKER_TOKEN, ...options });
  const worker = await joinWorker(hub, workerId);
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

/** Somebody who signed in with `role`, or did not, and the link of `s1` they hold. */
function whoever({ person, tenant, role, link }: Step): ServerPrincipal {
  const own =
    typeof person === "string"
      ? { ...known(person, [role as BrowserRole]), tenant_id: tenant ?? null }
      : anonymousPrincipal();
  return link === undefined ? own : holding(own, linkHolder("s1", link));
}

/** A session of that id, made at `at`. */
const session = (session_id: string, at = Date.now()) =>
  sessionDefinitionFrom({ session_id, connector_type: "shell" }, new Date(at).toISOString());

/** Play `scenario`. What outlives a restart is in `plane`. */
async function play({ input_mode, steps }: Scenario, plane?: SqliteControlPlane): Promise<void> {
  const tokens = new Map<string, string>();
  const clock = () => Date.now() / 1000;
  let links = 1;
  async function start() {
    const registry = new SessionRegistry([session("s1"), session("s2")], false);
    const built = await build(
      input_mode,
      {
        mayResume: (kept) => resumesInto(registry, kept),
        resumeStore: plane && new ControlPlaneResumeStore(plane, clock),
      },
      "s1",
    );
    return { registry, ...built };
  }
  let server = await start();
  const browsers = new Map<string, FakeSocket>();
  for (const step of steps) {
    const name = step.browser as string;
    const browser = browsers.get(name) as FakeSocket;
    if (step.do === "restart") {
      await server.worker.leave();
      server = await start();
      continue;
    }
    if (step.do === "connect") {
      const principal = whoever(step);
      const at = server.registry.definition(step.session ?? "s1");
      const standing = must(await terminalStanding(server.hub.authorization, principal, at, false), "a role");
      const joined = await joinBrowser(server.hub, {
        workerId: step.session ?? "s1",
        role: standing.role,
        principal,
        ...(step.link && { share: { token: `${step.link}-${links}` } }),
      });
      browsers.set(name, joined);
      tokens.set(name, tokenOf(joined));
    } else if (step.do === "leave") {
      await browser.leave();
      browsers.delete(name);
    } else if (step.do === "hijack") {
      await browser.say({ type: "hijack_request" });
    } else if (step.do === "release") {
      await browser.say({ type: "hijack_release" });
    } else if (step.do === "rotate") {
      links += 1;
    } else if (step.do === "recreate") {
      server.registry.remove("s1");
      server.registry.add(session("s1", Date.now() + 60_000));
    } else {
      browser.news();
      const token = step.token_of === undefined ? step.token : tokens.get(step.token_of);
      await browser.say({ type: "resume", token });
      expect(answer(browser), JSON.stringify(step)).toEqual(step.answer);
      if (step.answer !== null) {
        tokens.set(name, tokenOf(browser));
      }
    }
    expect(server.orders(), JSON.stringify(step)).toEqual(step.worker);
  }
  for (const socket of [...browsers.values(), server.worker]) {
    await socket.leave();
  }
}

describe("the reference's scenarios", () => {
  it.each(SCENARIOS)("$name ($input_mode)", (scenario) => play(scenario));

  it.each(RESTARTS)("$name ($input_mode), over a database", async (scenario) => {
    const directory = mkdtempSync(join(tmpdir(), "resume-"));
    const plane = new SqliteControlPlane({ databaseUrl: join(directory, "cp.db") });
    try {
      await plane.migrate();
      await play(scenario, plane);
    } finally {
      await plane.close();
      rmSync(directory, { recursive: true });
    }
  });

  it.each(HOLDERS)("a token $had had, shown by $shows, is their own: $same", ({ had, shows, same }) => {
    const holder = ({ issuer, tenant, subject, link }: Who) => {
      const own: ServerPrincipal = {
        ...(subject === undefined ? anonymousPrincipal() : known(subject, [])),
        tenant_id: tenant ?? null,
        claims: issuer === undefined ? {} : { iss: issuer },
      };
      return link === undefined
        ? holderOf({ principal: own })
        : holderOf({ principal: holding(own, linkHolder("s1", "control")), share: { token: link } });
    };
    expect(holder(had) === holder(shows)).toBe(same);
  });

  it("have their token's holder written as the reference writes it, for the next server may be that one", () => {
    const ann = { ...known("ann\u00eb", []), tenant_id: "acme", claims: { iss: "https://a.example" } };
    expect(holderOf({ principal: ann })).toBe('["https://a.example", "acme", "ann\\u00eb"]');
    expect(holderOf({ principal: known("ann", []) })).toBe('[null, null, "ann"]');
    const link = { principal: holding(anonymousPrincipal(), linkHolder("s1", "share")), share: { token: "one" } };
    expect(holderOf(link)).toBe(`["link", "${hashToken("one")}"]`);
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

  it("is used up by somebody else who shows it, even where it opens nothing", async () => {
    const log = recording();
    const { hub, worker } = await build("open", { logger: log.logger });
    const lost = await joinBrowser(hub);
    const token = tokenOf(lost);
    await lost.leave();
    const bob = await joinBrowser(hub, { workerId: "w2", principal: known("bob", ["admin"]) });
    await bob.say({ type: "resume", token });
    expect(log.events("ws_browser_resume_failed")).toEqual([{ worker_id: "w2", reason: "another_holder" }]);
    expect(await hub.resume.store.get(token)).toBeUndefined();
    for (const socket of [bob, worker]) {
      await socket.leave();
    }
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
