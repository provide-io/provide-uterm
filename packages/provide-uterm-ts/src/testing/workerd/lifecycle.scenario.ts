//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The shared session-lifecycle security contract, on the Worker in a workerd
 * of this machine.
 *
 * `scripts/run_session_lifecycle_security_scenarios.py` runs this file as the
 * adapter of `cloudflare_typescript` and compares what it observed. Run with
 * the other scenarios it makes the same comparison itself.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { encodeControlFrame } from "../../control-channel/index.ts";
import { CHANNEL_DATA, encodeFrame } from "../../tunnel/protocol.ts";
import { tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { SPEC_DIR } from "../golden.ts";
import { type Frame, LocalWorkerd, type Peer } from "./local-workerd.ts";

/** How long nothing has to come for it to count as not coming. */
const QUIET_MS = 300;

interface Input {
  operation:
    | "fragment_message"
    | "browser_quota"
    | "governed_input"
    | "resume_ownership"
    | "non_owner_hijack_step"
    | "owner_handoff";
  route: string;
  worker_id: string;
  transport: "browser" | "worker" | "tunnel";
  payload: string;
  fragment_count: number;
  oversized_bytes: number;
  case: string;
  principal: string;
  competing_principal: string;
  owner: string;
  non_owner: string;
  outgoing_owner: string;
  incoming_owner: string;
}

interface Scenario {
  id: string;
  input: Input;
  expected: Record<string, unknown>;
  backends: { cloudflare_typescript: { status: string; expected: Record<string, unknown> } };
}

const contractPath =
  process.env.SESSION_LIFECYCLE_SCENARIO_CONTRACT ?? join(SPEC_DIR, "session_lifecycle_security_scenarios.json");
const outputPath = process.env.SESSION_LIFECYCLE_SCENARIO_OUTPUT;
const contract = JSON.parse(readFileSync(contractPath, "utf8")) as {
  result_defaults: Record<string, unknown>;
  scenarios: Scenario[];
};

let app: LocalWorkerd;
beforeAll(async () => {
  app = await LocalWorkerd.start({ HIJACK_LEASE_S: "300" });
});
afterAll(async () => await app?.stop());

const admin = async (subject: string) => ({ token: await tokenFor(subject, ["admin"]) });

/** Connect an admin, and say with which token they can come back. */
async function browse(sessionId: string, subject: string): Promise<{ peer: Peer; resumeToken: unknown }> {
  const peer = await app.connect(`/ws/browser/${sessionId}/term`, await admin(subject));
  const hello = await peer.next("hello");
  await peer.next("hijack_state");
  return { peer, resumeToken: hello.resume_token };
}

const work = async (sessionId: string): Promise<Peer> =>
  await app.connect(`/ws/worker/${sessionId}/term`, { token: WORKER_TOKEN });

async function acquire(browser: Peer, worker: Peer): Promise<void> {
  browser.say({ type: "hijack_request" });
  expect(await worker.next("control")).toMatchObject({ action: "pause" });
  expect(await browser.next("hijack_state")).toMatchObject({ owner: "me" });
}

/** What comes that should not. */
async function surplus(peer: Peer): Promise<Frame[]> {
  await sleep(QUIET_MS);
  return peer.rest();
}

const isTerm = ({ type }: Frame): boolean => type === "term";

/** A message in several fragments, of which the last is held back, and then one that is too large. */
async function fragments(input: Input): Promise<Record<string, unknown>> {
  const { transport, payload, worker_id: id, oversized_bytes: tooMany, fragment_count: count } = input;
  const agent = transport === "tunnel" ? await app.connect(`/tunnel/${id}`, { token: WORKER_TOKEN }) : await work(id);
  const { peer: browser } = await browse(id, "admin");
  const [sender, receiver] = transport === "browser" ? [browser, agent] : [agent, browser];
  const typed = (data: string) => encodeControlFrame({ type: "input", data });
  const shown = (data: string) => encodeFrame(CHANNEL_DATA, Buffer.from(data));
  const wire = { browser: typed, worker: (data: string) => data, tunnel: shown }[transport];
  if (transport === "browser") {
    await acquire(browser, agent);
  }
  const before: Frame[] = [];
  await sender.sayInFragments(wire(payload), count, async () => {
    before.push(...(await surplus(receiver)).filter(isTerm));
  });
  const after = [await receiver.next("term"), ...(await surplus(receiver)).filter(isTerm)];
  sender.say(wire("X".repeat(tooMany)));
  // The agent of a tunnel has no way to be told.
  const isTold = transport === "tunnel" || String((await sender.next("error")).message).includes("too large");
  return {
    route: `${transport}_websocket`,
    status_code: 101,
    fragment_count: count,
    pre_final_actions: before.length,
    post_final_actions: after.length,
    oversized_refused: isTold && (await surplus(receiver)).filter(isTerm).length === 0,
    delivered_payloads: after.map(({ data }) => data),
  };
}

/** What the Worker says that it cannot do. */
async function unsupported({ operation }: Input): Promise<Record<string, unknown>> {
  const isQuota = operation === "browser_quota";
  const response = await app.ask(`/api/lifecycle/${isQuota ? "browser-quota" : "governance"}`, await admin("admin"));
  const { error } = (await response.json()) as { error: string };
  return {
    route: "http",
    status_code: response.status,
    error,
    ...(isQuota ? {} : { policy_decision: "unsupported" }),
  };
}

const isResumed = ({ type, resumed }: Frame): boolean => type === "hello" && resumed === true;

/** Come back with a token, and say whether that was taken. */
async function resume(sessionId: string, subject: string, token: unknown): Promise<{ peer: Peer; taken: boolean }> {
  const { peer } = await browse(sessionId, subject);
  peer.say({ type: "resume", token });
  // What is said next is answered next.
  peer.say({ type: "ping" });
  return { peer, taken: (await peer.upTo("heartbeat")).some(isResumed) };
}

async function resumeOwnership(input: Input): Promise<Record<string, unknown>> {
  const { worker_id: id, principal, case: which, competing_principal: rival } = input;
  const worker = await work(id);
  const { peer: original, resumeToken } = await browse(id, principal);
  await acquire(original, worker);
  await original.close();
  expect(await worker.next("control")).toMatchObject({ action: "resume" });
  const result = { route: "browser_websocket", status_code: 101 };
  if (which === "current_owner") {
    const { peer, taken } = await resume(id, principal, resumeToken);
    expect(await worker.next("control")).toMatchObject({ action: "pause" });
    peer.say({ type: "input", data: "resume-proof" });
    const { data } = await worker.next("term");
    const { taken: takenAgain } = await resume(id, principal, resumeToken);
    return {
      ...result,
      resume_succeeded: taken,
      ownership_restored: data === "resume-proof",
      replay_rejected: !takenAgain,
    };
  }
  const { peer: competitor } = await browse(id, rival);
  await acquire(competitor, worker);
  const { taken } = await resume(id, principal, resumeToken);
  competitor.say({ type: "hijack_step" });
  const { action } = await worker.next("control");
  return { ...result, resume_succeeded: taken, competing_owner_preserved: !taken && action === "step" };
}

async function nonOwnerStep({ worker_id: id, owner, non_owner: other }: Input): Promise<Record<string, unknown>> {
  const worker = await work(id);
  const { peer: holder } = await browse(id, owner);
  const { peer: stranger } = await browse(id, other);
  await acquire(holder, worker);
  stranger.say({ type: "hijack_step" });
  const { message } = await stranger.next("error");
  return {
    route: "browser_websocket",
    status_code: 101,
    error: message,
    non_owner_refused: (await surplus(worker)).length === 0,
  };
}

async function ownerHandoff(input: Input): Promise<Record<string, unknown>> {
  const { worker_id: id, outgoing_owner: from, incoming_owner: to, payload } = input;
  const worker = await work(id);
  const { peer: outgoing } = await browse(id, from);
  const { peer: incoming } = await browse(id, to);
  await acquire(outgoing, worker);
  incoming.say({ type: "hijack_request" });
  const { message: contested } = await incoming.next("error");
  outgoing.say({ type: "hijack_release" });
  const { action: released } = await worker.next("control");
  await incoming.next("hijack_state");
  await acquire(incoming, worker);
  outgoing.rest();
  // The one who gave it away types, and then the one who has it.
  outgoing.say({ type: "input", data: "stale" });
  const { message: stale } = await outgoing.next("error");
  incoming.say({ type: "input", data: payload });
  const delivered = [await worker.next("term"), ...(await surplus(worker)).filter(isTerm)].map(({ data }) => data);
  return {
    route: "browser_websocket",
    status_code: 101,
    handoff_completed: contested === "already_hijacked" && released === "resume",
    stale_owner_refused: stale === "not_owner" && !delivered.includes("stale"),
    successor_owner_accepted: delivered.includes(payload),
    delivered_payloads: delivered,
  };
}

const OPERATIONS: Record<Input["operation"], (input: Input) => Promise<Record<string, unknown>>> = {
  fragment_message: fragments,
  browser_quota: unsupported,
  governed_input: unsupported,
  resume_ownership: resumeOwnership,
  non_owner_hijack_step: nonOwnerStep,
  owner_handoff: ownerHandoff,
};

const claimed = contract.scenarios.filter(({ backends }) => backends.cloudflare_typescript.status !== "unserved");
const observations: Record<string, unknown>[] = [];

describe("the shared session-lifecycle contract", () => {
  it.each(claimed)("is met: $id", async ({ id, input, expected, backends }) => {
    const claim = backends.cloudflare_typescript;
    const seen = {
      ...contract.result_defaults,
      ...(await OPERATIONS[input.operation](input)),
      id,
      status: claim.status,
    };
    observations.push(seen);
    if (outputPath === undefined) {
      expect(seen).toEqual({ ...contract.result_defaults, ...expected, ...claim.expected, id, status: claim.status });
    }
  });

  it("claims every scenario whose route the Worker has", async () => {
    expect(observations).toHaveLength(claimed.length);
    if (outputPath !== undefined) {
      writeFileSync(outputPath, `${JSON.stringify(observations, null, 2)}\n`, "utf8");
    }
    for (const { input } of contract.scenarios.filter((scenario) => !claimed.includes(scenario))) {
      const path = input.route.replace(/\{\w+\}/, "w1");
      expect((await app.ask(path, { method: "POST", ...(await admin("admin")) })).status).toBe(404);
    }
  });
});
