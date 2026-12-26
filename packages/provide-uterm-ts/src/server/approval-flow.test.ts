//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What browsers type while a policy looks on, and who is told what of a command that waits. */

import { afterEach, describe, expect, it, vi } from "vitest";
import { FanOutController, type FanOutPolicyDecision, fanOutGroup } from "../fanout/index.ts";
import type { BrowserRole } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  type FakeSocket,
  type Joining,
  joinBrowser,
  joinWorker,
  known,
  WORKER_TOKEN,
} from "../testing/socket-harness.ts";
import { SessionFanOutHub } from "./fanout-hub.ts";
import type { InputDecision, InputPolicyContext } from "./input-policy.ts";
import { SESSION_HUB_MAX_BUFFER_CHARS, SessionHub } from "./session-hub.ts";
import { sessionDefinitionFrom } from "./session-status.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

type Frame = Record<string, unknown>;

interface Outcome {
  approvals: Record<string, Record<"admin" | "session_admin" | "operator" | "viewer" | "events", Frame[]>>;
  command: string;
  decision: "approve" | "reject" | "expire";
  now: { action: "allow" | "deny" | "hold"; reason: string | null };
  unreadable: string[];
}

const {
  approvals_shown: SHOWN,
  fanout_outcomes: OUTCOMES,
  typed_events: TYPED,
} = loadGolden<{
  approvals_shown: {
    tenants: Record<string, string | null>;
    held: { id: string; status: string; worker_id: string; worker_ids: string[] }[];
    later: { who: string; shown: Frame[] }[];
    typed: { command: string; reason: string; cases: { who: string; shown: string[]; terminal: string }[] };
  };
  fanout_outcomes: Outcome[];
  typed_events: { keys: string; input_send: string }[];
}>("security_identity_golden.json");

/** The people the corpora speak of, and what each is in every session. */
const PEOPLE: Readonly<Record<string, Joining & { principal: ServerPrincipal; role: BrowserRole }>> = {
  admin: { principal: known("root", ["admin"]), role: "admin" },
  tenant_admin: { principal: { ...known("boss", ["admin"]), tenant_id: "acme" }, role: "admin" },
  outsider: { principal: { ...known("boss", ["admin"]), tenant_id: "globex" }, role: "viewer", onlyWatches: true },
  session_admin: { principal: known("guest", ["admin"], "w1"), role: "admin" },
  operator: { principal: known("olga", ["operator"]), role: "operator" },
  viewer: { principal: known("victor", ["viewer"]), role: "viewer" },
};

type Judge = (
  text: string,
  context: InputPolicyContext,
) => Partial<InputDecision> & { action: InputDecision["action"] };

/** A hub whose policy is `judge`, with a worker anybody may type into. */
async function build(judge?: Judge) {
  let clock = 1_700_000_000;
  let mono = 1000;
  const judged: [string, InputPolicyContext][] = [];
  const hub = new SessionHub({
    workerToken: WORKER_TOKEN,
    sessionOf: (workerId) =>
      workerId in SHOWN.tenants
        ? sessionDefinitionFrom({ session_id: workerId, tenant_id: SHOWN.tenants[workerId] }, "")
        : undefined,
    now: () => mono,
    wallNow: () => clock,
    browserRate: 1000,
    ...(judge === undefined
      ? {}
      : {
          inputPolicy: {
            interceptInput: async (text, context) => {
              judged.push([text, context]);
              return { timeoutS: 60, ...judge(text, context) } as InputDecision;
            },
          },
        }),
  });
  const worker = await joinWorker(hub);
  await worker.say({ type: "worker_hello", input_mode: "open", protocol_version: 1 });
  worker.news();
  return {
    hub,
    worker,
    judged,
    /** What reached the worker's terminal since this was last asked. */
    typed: () => worker.news().flatMap((frame) => (frame.type === "data" ? [frame.data] : [])),
    events: (workerId = "w1") => (hub.registry.get(workerId)?.events.toArray() ?? []) as unknown as Frame[],
    pass: (seconds: number) => {
      clock += seconds;
      mono += seconds;
    },
  };
}

const errors = (browser: FakeSocket) =>
  browser.news().flatMap((frame) => (frame.type === "error" ? [frame.message] : []));
const HOLD: Judge = (text) => ({ action: /hold/.test(text) ? "hold" : /deny/.test(text) ? "deny" : "allow" });

afterEach(() => {
  vi.restoreAllMocks();
});

describe("typing", () => {
  it.each(TYPED)("is among the events without its secrets: %#", async ({ keys, input_send }) => {
    const { hub, worker, typed, events } = await build();
    const browser = await joinBrowser(hub, { role: "operator" });
    await browser.type(keys);
    expect(typed().join("")).toBe(keys);
    expect(events().filter(({ type }) => type === "input_send")).toMatchObject([
      { data: { owner: "dashboard_ws", keys: input_send } },
    ]);
    await browser.leave();
    await worker.leave();
  });

  it("takes what a control frame carries as the text of it", async () => {
    const { hub, worker, typed } = await build();
    const browser = await joinBrowser(hub, { role: "operator" });
    await browser.say({ type: "input", data: 7 });
    await browser.say({ type: "input", data: "" });
    await browser.say({ type: "input" });
    expect(typed()).toEqual(["7"]);
    await browser.leave();
    await worker.leave();
  });

  it("is not for a viewer, nor beside somebody who took over", async () => {
    const { hub, worker, typed } = await build();
    const [viewer, admin, operator] = [
      await joinBrowser(hub, { role: "viewer" }),
      await joinBrowser(hub),
      await joinBrowser(hub, { role: "operator" }),
    ];
    await viewer.type("a");
    await hub.setInputMode("w1", "hijack");
    await admin.type("b");
    await admin.say({ type: "hijack_request" });
    await operator.type("c");
    await admin.type("d");
    expect(typed()).toEqual(["d"]);
    for (const socket of [viewer, admin, operator, worker]) {
      await socket.leave();
    }
  });

  it("is refused when it is too long, or nobody is there to read it", async () => {
    const { hub, worker, typed } = await build();
    const browser = await joinBrowser(hub);
    browser.news();
    // Characters are counted, not the halves of one.
    await browser.type("\u{1f511}".repeat(10_000));
    expect(errors(browser)).toEqual([]);
    expect(typed()).toEqual(["\u{1f511}".repeat(10_000)]);
    await browser.type("x".repeat(10_001));
    expect(errors(browser)).toEqual(["Input too long."]);
    worker.broken = true;
    await browser.type("x");
    expect(errors(browser)).toEqual(["Worker connection lost."]);
    expect(typed()).toEqual([]);
    await browser.leave();
    await worker.leave();
  });
});

describe("typing under a policy", () => {
  it("is judged as whoever it is, a line at a time", async () => {
    const { hub, worker, judged, typed } = await build(HOLD);
    const browser = await joinBrowser(hub, { principal: known("eve", ["viewer", "operator"]), role: "admin" });
    browser.news();
    await browser.type("l");
    await browser.type("s; pwd");
    expect(typed()).toEqual([]);
    await browser.type("\r");
    expect(typed()).toEqual(["ls; pwd\r"]);
    expect(judged.map(([text]) => text)).toEqual(["l", "ls", "pwd"]);
    expect(judged[0]?.[1]).toEqual({
      workerId: "w1",
      clientId: "eve",
      tenantId: null,
      sessionTenantId: "acme",
      role: "operator",
      action: "input",
      metadata: { principal: { subject_id: "eve", roles: ["operator", "viewer"] } },
    });
    await browser.type("deny");
    await browser.type("ls && deny it\r");
    expect(errors(browser)).toEqual([
      "Command part blocked by policy: deny",
      "Command part blocked by policy: deny it",
    ]);
    expect(typed()).toEqual([]);
    await browser.leave();
    await worker.leave();
  });

  it("is not delivered to whoever took the worker over while it was judged", async () => {
    let meanwhile: () => unknown = () => undefined;
    const { hub, worker, typed } = await build((text, context) => {
      meanwhile();
      return HOLD(text, context);
    });
    const browser = await joinBrowser(hub);
    browser.news();
    meanwhile = () => hub.connections.setWorkerHello("w1", "hijack");
    await browser.type("ls\r");
    expect(typed()).toEqual([]);
    expect(errors(browser)).toEqual([]);
    await browser.leave();
    await worker.leave();
  });

  it("counts for a viewer what has no role of its own", async () => {
    const { hub, worker, judged } = await build(HOLD);
    const browser = await joinBrowser(hub, { principal: known("eve", []), role: "operator" });
    await browser.type("ls\r");
    expect(judged[0]?.[1].role).toBe("viewer");
    await browser.leave();
    await worker.leave();
  });

  it("refuses a second command under the id of one that waits", async () => {
    const { hub, worker } = await build(() => ({ action: "hold", requestId: "same" }));
    const [first, second] = [await joinBrowser(hub), await joinBrowser(hub)];
    await first.type("a\r");
    second.news();
    await second.type("b\r");
    expect(errors(second)).toEqual(["Approval request ID collision."]);
    await first.leave();
    await second.leave();
    await worker.leave();
  });
});

/** The one command that waits. */
const waiting = (hub: SessionHub) => hub.approvals.pending()[0]?.id as string;

describe("a command that waits", () => {
  it("is delivered with what was typed since, each judged in its turn", async () => {
    const { hub, worker, typed, events } = await build(HOLD);
    const browser = await joinBrowser(hub, { role: "operator" });
    browser.news();
    await browser.type("hold 1\r");
    await browser.type("ls\rhold 2\r");
    await browser.type("pwd\r");
    expect(typed()).toEqual([]);
    expect(await hub.approvalFlow.resolve("w1", waiting(hub), true)).toEqual({
      delivered: true,
      detail: "replay_pending",
    });
    // Judged as one command: what follows a line is not let through before it.
    expect(typed()).toEqual(["hold 1\r"]);
    await browser.type("more\r");
    expect(typed()).toEqual([]);
    expect(await hub.approvalFlow.resolve("w1", waiting(hub), true)).toEqual({ delivered: true });
    expect(typed().join("")).toBe("ls\rhold 2\rpwd\rmore\r");
    await browser.type("ls\r");
    expect(typed()).toEqual(["ls\r"]);
    expect(events().filter(({ type }) => type === "approval_resolved")).toMatchObject([
      { data: { outcome: "approved", detail: "replay_pending" } },
      { data: { outcome: "approved", detail: null } },
    ]);
    await browser.leave();
    await worker.leave();
  });

  it("loses nothing that is typed while what was typed before is judged", async () => {
    let meanwhile: (() => Promise<void>) | undefined;
    const { hub, worker, typed } = await build((text) => {
      void meanwhile?.();
      meanwhile = undefined;
      return HOLD(text, {} as InputPolicyContext);
    });
    const principal = { ...known("eve", ["operator"]), tenant_id: "acme" };
    const browser = await joinBrowser(hub, { role: "operator", principal });
    await browser.type("hold 1\r");
    await browser.type("hold 2\r");
    const [first] = hub.approvals.pending();
    expect(first).toMatchObject({ submitterId: "eve", submitterTenantId: "acme" });
    const peer = first?.originBrowser as BrowserPeer;
    meanwhile = async () => void hub.heldInput.keep(peer, "ls\r");
    await hub.approvalFlow.resolve("w1", first?.id as string, true);
    await hub.approvalFlow.resolve("w1", waiting(hub), true);
    expect(typed().join("")).toBe("hold 1\rhold 2\rls\r");
    await browser.leave();
    await worker.leave();
  });

  it("is not typed for a browser that has left meanwhile", async () => {
    const { hub, worker, typed } = await build(HOLD);
    const browser = await joinBrowser(hub, { role: "operator" });
    await browser.type("hold\r");
    const id = waiting(hub);
    await browser.leave();
    expect(await hub.approvalFlow.resolve("w1", id, true)).toEqual({ delivered: false, detail: "invalid_owner" });
    expect(typed()).toEqual([]);
    await worker.leave();
  });

  it("frees the browser with what it says of what was typed since", async () => {
    const { hub, worker, typed } = await build(HOLD);
    const browser = await joinBrowser(hub, { role: "operator" });
    await browser.type("hold\r");
    await browser.type("deny\r");
    browser.news();
    expect(await hub.approvalFlow.resolve("w1", waiting(hub), true)).toEqual({
      delivered: true,
      detail: "replay_blocked",
    });
    expect(errors(browser)).toEqual(["Command part blocked by policy: deny\r"]);
    typed();
    await browser.type("hold\r");
    await browser.type("ls\r");
    const send = hub.lease.sendOwned.bind(hub.lease);
    vi.spyOn(hub.lease, "sendOwned").mockImplementationOnce(send).mockResolvedValueOnce("no_worker");
    expect(await hub.approvalFlow.resolve("w1", waiting(hub), true)).toEqual({
      delivered: true,
      detail: "replay_failed",
    });
    expect(typed()).toEqual(["hold\r"]);
    await browser.type("ls\r");
    expect(typed()).toEqual(["ls\r"]);
    await browser.leave();
    await worker.leave();
  });

  it("is typed under the ownership it was typed under, or not at all", async () => {
    const { hub, worker, typed } = await build(HOLD);
    const browser = await joinBrowser(hub);
    await browser.type("hold\r");
    await hub.setInputMode("w1", "hijack");
    await browser.say({ type: "hijack_request" });
    typed();
    expect(await hub.approvalFlow.resolve("w1", waiting(hub), true)).toEqual({
      delivered: false,
      detail: "invalid_owner",
    });
    expect(typed()).toEqual([]);
    expect(hub.heldInput.waits([...(hub.registry.get("w1")?.browsers.keys() ?? [])][0] as object as never)).toBe(false);
    await browser.leave();
    await worker.leave();
  });

  it("goes with whatever was typed since when it is rejected, or nobody decides", async () => {
    const { hub, worker, typed, pass } = await build(HOLD);
    const browser = await joinBrowser(hub);
    await browser.type("hold\r");
    await browser.type("ls\r");
    await hub.approvalFlow.resolve("w1", waiting(hub), false);
    await browser.type("pwd\r");
    expect(typed()).toEqual(["pwd\r"]);
    await browser.type("hold\r");
    pass(61);
    await hub.approvals.cleanupExpired();
    expect(browser.of("approval_resolved").at(-1)).toMatchObject({ outcome: "timeout", detail: "expired" });
    await browser.type("pwd\r");
    expect(typed()).toEqual(["pwd\r"]);
    await browser.leave();
    await worker.leave();
  });

  it("lets its browser type only so much meanwhile", async () => {
    const { hub, worker } = await build(HOLD);
    const browser = await joinBrowser(hub);
    await browser.type("hold\r");
    browser.news();
    await browser.type("x".repeat(SESSION_HUB_MAX_BUFFER_CHARS));
    expect(errors(browser)).toEqual([]);
    await browser.type("x");
    expect(errors(browser)).toEqual(["Input too long."]);
    await browser.leave();
    await worker.leave();
  });

  it("is refused, and its browser freed, when typing it fails", async () => {
    const { hub, worker, typed } = await build(HOLD);
    const browser = await joinBrowser(hub);
    await browser.type("hold\r");
    const id = waiting(hub);
    vi.spyOn(hub.lease, "sendOwned").mockRejectedValueOnce(new Error("fault"));
    await expect(hub.approvalFlow.resolve("w1", id, true)).rejects.toThrow("fault");
    expect(hub.approvals.get(id)?.status).toBe("refused");
    await browser.type("ls\r");
    expect(typed()).toEqual(["ls\r"]);
    await browser.leave();
    await worker.leave();
  });

  it("needs somebody who typed it", async () => {
    const { hub, worker } = await build();
    hub.approvals.add({
      id: "stray",
      workerId: "w1",
      submitterId: "nobody",
      submitterTenantId: null,
      command: "ls\n",
      status: "pending",
      createdAt: 1_700_000_000,
      expiresAt: 1_700_000_060,
    });
    expect(await hub.approvalFlow.resolve("w1", "stray", true)).toEqual({ delivered: false, detail: "invalid_owner" });
    await worker.leave();
  });
});

describe("who is shown a command that waits", () => {
  it.each(SHOWN.typed.cases)("as it is typed: $who", async ({ who, shown, terminal }) => {
    const { hub, worker } = await build(() => ({ action: "hold" }));
    const watching = await joinBrowser(hub, PEOPLE[who]);
    const typist = await joinBrowser(hub, { role: "operator", principal: known("typist", ["operator"]) });
    watching.news();
    await typist.type(SHOWN.typed.command);
    expect(watching.of("approval_pending").map(({ command }) => command)).toEqual(shown);
    await hub.approvalFlow.resolve("w1", waiting(hub), false, SHOWN.typed.reason);
    expect(watching.of("data").map(({ data }) => data)).toEqual(terminal === "" ? [] : [terminal]);
    for (const socket of [watching, typist, worker]) {
      await socket.leave();
    }
  });

  it.each(SHOWN.later)("to somebody who comes later: $who", async ({ who, shown }) => {
    const { hub, worker } = await build();
    for (const { id, status, worker_id: workerId, worker_ids: workerIds } of SHOWN.held) {
      const held = hub.approvals.add({
        id,
        workerId,
        workerIds,
        isFanout: workerIds.length > 0,
        submitterId: "typist",
        submitterTenantId: null,
        command: `echo ${id}\n`,
        status: "pending",
        createdAt: 1_700_000_000,
        expiresAt: 1_700_000_060,
      });
      if (status !== "pending") {
        hub.approvals.resolve(id, status as "rejected", held?.revision as number);
      }
    }
    const watching = await joinBrowser(hub, PEOPLE[who]);
    expect(watching.of("approval_pending").map(({ expires_at, ts, ...frame }) => frame)).toEqual(shown);
    await watching.leave();
    await worker.leave();
  });

  it("but not once it is decided", async () => {
    const { hub, worker } = await build();
    const add = (id: string) =>
      hub.approvals.add({
        id,
        workerId: "w1",
        submitterId: "typist",
        submitterTenantId: null,
        command: id,
        status: "pending",
        createdAt: 1_700_000_000,
        expiresAt: 1_700_000_060,
      });
    add("first");
    add("second");
    const pending = hub.approvals.pending();
    vi.spyOn(hub.approvals, "pending").mockReturnValue(pending);
    await hub.approvalFlow.resolve("w1", "second", false);
    const watching = await joinBrowser(hub, PEOPLE.admin);
    expect(watching.of("approval_pending").map(({ request_id }) => request_id)).toEqual(["first"]);
    await watching.leave();
    await worker.leave();
  });
});

/** Two sessions somebody may read, one nobody may, and a group of all three that `decide` holds. */
async function buildGroup(decide: () => FanOutPolicyDecision, unreadable: string[] = []) {
  const built = await build();
  const { hub } = built;
  const workers = [built.worker];
  const watching: Record<string, Record<string, FakeSocket>> = {};
  for (const workerId of ["w1", "w2", "secret"]) {
    if (workerId !== "w1") {
      workers.push(await joinWorker(hub, workerId));
    }
    watching[workerId] = {};
    for (const [who, joining] of Object.entries(PEOPLE)) {
      (watching[workerId] as Record<string, FakeSocket>)[who] = await joinBrowser(hub, { workerId, ...joining });
    }
  }
  const port = new SessionFanOutHub(hub);
  const controller = new FanOutController({
    hub: port,
    now: () => 1_700_000_000,
    isGlobalAdmin: async () => true,
    resolveSession: async (workerId) => workerId,
    canReadSession: async (_principal, workerId) => !unreadable.includes(workerId as string),
    policyGate: { interceptFanout: async () => decide() },
  });
  port.serve(controller);
  const sender = known("sender", ["admin"]);
  await controller.createGroup(
    fanOutGroup({
      groupId: "g1",
      name: "all",
      workerIds: ["w1", "w2", "secret"],
      createdBy: "/sender",
      createdAt: 0,
      quiesceMs: 100,
      maxResponseMs: 500,
    }),
    "/sender",
  );
  return {
    ...built,
    port,
    controller,
    workers,
    watching,
    send: () => controller.send("g1", "ls\n", sender),
    done: async () => {
      for (const socket of [...Object.values(watching).flatMap((one) => Object.values(one)), ...workers]) {
        await socket.leave();
      }
    },
  };
}

describe("a command for a group that waits", () => {
  it.each(OUTCOMES)("is the business of whoever can decide: $decision, $now.action", async (row) => {
    let decision: FanOutPolicyDecision = { action: "hold" };
    const group = await buildGroup(() => decision, row.unreadable);
    const { hub } = group;
    const { approvalId } = await group.send();
    decision = { action: row.now.action, ...(row.now.reason === null ? {} : { reason: row.now.reason }) };
    if (row.decision === "expire") {
      group.pass(301);
      await hub.approvals.cleanupExpired();
    } else {
      await hub.approvalFlow.resolve("group:g1", approvalId as string, row.decision === "approve");
    }
    const told = (frames: Frame[]) =>
      frames
        .filter(({ type }) => /^approval_/.test(String(type)))
        .map(({ expires_at, ts, seq, ...frame }) =>
          JSON.parse(JSON.stringify(frame).replaceAll(approvalId as string, "<id>")),
        );
    const seen = Object.entries(group.watching).map(([workerId, people]) => [
      workerId,
      {
        ...Object.fromEntries(Object.entries(people).map(([who, socket]) => [who, told(socket.received)])),
        events: told(group.events(workerId)),
      },
    ]);
    expect(Object.fromEntries(seen)).toEqual(row.approvals);
    // Nothing is left that could be sent.
    expect(await group.controller.releaseApprovedCommand(approvalId as string, 1)).toBeUndefined();
    await group.done();
  });

  it("names whom it did not reach to the admin who decided, and to nobody else", async () => {
    let decision: FanOutPolicyDecision = { action: "hold" };
    const group = await buildGroup(() => decision, []);
    const decide = async () => {
      decision = { action: "hold" };
      const { approvalId } = await group.send();
      decision = { action: "allow" };
      return group.hub.approvalFlow.resolve("group:g1", approvalId as string, true);
    };
    expect(await decide()).toEqual({ delivered: true });
    (group.workers[1] as FakeSocket).broken = true;
    expect(await decide()).toEqual({ delivered: true, detail: "fanout_partial_failure:w2" });
    for (const worker of group.workers) {
      worker.broken = true;
    }
    expect(await decide()).toEqual({ delivered: false, detail: "fanout_delivery_failed:w1,w2,secret" });
    decision = { action: "hold" };
    vi.spyOn(group.controller, "releaseApprovedCommand").mockResolvedValueOnce({
      ...(await group.send()),
      results: [],
      failedSessions: [],
    });
    expect(await group.hub.approvalFlow.resolve("group:g1", waiting(group.hub), true)).toEqual({
      delivered: false,
      detail: "fanout_no_targets",
    });
    expect(JSON.stringify(group.events())).not.toContain("fanout_partial_failure:");
    await group.done();
  });

  it("is refused when nothing can send it", async () => {
    const group = await buildGroup(() => ({ action: "hold" }));
    const { approvalId } = await group.send();
    group.port.onApprovalExpired?.({ id: approvalId as string, revision: 1 });
    expect(await group.hub.approvalFlow.resolve("group:g1", approvalId as string, true)).toEqual({
      delivered: false,
      detail: "fanout_approval_not_pending",
    });
    await group.send();
    group.hub.approvalFlow.fanOuts = undefined;
    expect(await group.hub.approvalFlow.resolve("group:g1", waiting(group.hub), true)).toEqual({
      delivered: false,
      detail: "fanout_controller_unavailable",
    });
    await group.port.announceHold("gone");
    await group.done();
  });
});

describe("what a group's sessions answer", () => {
  it("is what they print from then on, until they are quiet or gone", async () => {
    const group = await buildGroup(() => ({ action: "allow" }));
    const sending = group.send();
    await expect.poll(() => group.hub.events.watcherCount("secret"), { interval: 1 }).toBe(1);
    await (group.workers[0] as FakeSocket).type("one ");
    await (group.workers[0] as FakeSocket).type("two");
    await (group.workers[1] as FakeSocket).say({ type: "snapshot", screen: "a screen" });
    group.hub.events.closeWorker("secret");
    const { results } = await sending;
    expect(results.map(({ workerId, outputDelta }) => [workerId, outputDelta])).toEqual([
      ["w1", "one two"],
      ["w2", "a screen"],
      ["secret", ""],
    ]);
    await group.done();
  });

  it("is held up to a limit", async () => {
    const group = await buildGroup(() => ({ action: "allow" }));
    const capture = await group.port.openOutputCapture("w1");
    for (let line = 0; line < 2001; line += 1) {
      await group.hub.appendEvent("w1", "term", { data: `${line},` });
    }
    await group.hub.appendEvent("w1", "input_send", {});
    const output = (await capture?.collect({ quiesceMs: 5, maxMs: 1000 }))?.output ?? "";
    expect(output.slice(0, 4)).toBe("1,2,");
    expect(output).toHaveLength("1,".length * 9 + 3 * 90 + 4 * 900 + 5 * 1001);
    await capture?.close();
    expect(group.hub.events.watcherCount("w1")).toBe(0);
    await group.done();
  });
});
