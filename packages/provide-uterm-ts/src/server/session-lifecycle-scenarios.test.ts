//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The shared session-lifecycle security contract, on a server that is running.
 *
 * `scripts/run_session_lifecycle_security_scenarios.py` runs this file as the
 * TypeScript adapter and compares what it observed. Run with the rest of the
 * suite it makes the same comparison itself.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { registerConnector, ShellSessionConnector, type WorkerMessage } from "../connectors/index.ts";
import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import { buildWebhookSignature, encodeJwt } from "../serverauth/index.ts";
import { SPEC_DIR } from "../testing/golden.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { WirePeer } from "../testing/wire-peer.ts";
import { CHANNEL_DATA, encodeFrame } from "../tunnel/index.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { serveApp } from "./node-http.ts";

interface Claim {
  status: "served" | "unsupported" | "unserved";
  expected: Record<string, unknown>;
}

interface Input {
  operation: string;
  route: string;
  worker_id: string;
  principal: string;
  payload: string;
  transport: "browser" | "worker" | "tunnel";
  fragment_count: number;
  oversized_bytes: number;
  limit: number;
  decision: string;
  case: string;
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
  backends: { typescript: Claim };
}

interface Contract {
  result_defaults: Record<string, unknown>;
  scenarios: Scenario[];
}

const contractPath =
  process.env.SESSION_LIFECYCLE_SCENARIO_CONTRACT ?? join(SPEC_DIR, "session_lifecycle_security_scenarios.json");
const outputPath = process.env.SESSION_LIFECYCLE_SCENARIO_OUTPUT;
const contract = JSON.parse(readFileSync(contractPath, "utf8")) as Contract;
const claimed = (served: boolean) =>
  contract.scenarios.filter(({ backends }) => (backends.typescript.status === "unserved") !== served);

const POLICY_SECRET = "policy-signing-secret"; // pragma: allowlist secret

/** What reached the terminal of the session under test. */
let typed: string[] = [];

class RecordingConnector extends ShellSessionConnector {
  override async handleInput(data: string): Promise<WorkerMessage[]> {
    typed.push(data);
    return super.handleInput(data);
  }
}

/** An operator's policy engine that answers everything with `decision`, signed. */
async function policyEngine() {
  const engine = {
    decision: { action: "allow" } as Record<string, unknown>,
    status: 200,
    /** Whether everything it was asked was signed. Nothing when it was not asked. */
    signed: undefined as boolean | undefined,
    url: "",
    close: () => new Promise<void>((done) => server.close(() => done())),
  };
  const server = createServer((asked, answer) => {
    const question: Buffer[] = [];
    asked.on("data", (chunk: Buffer) => question.push(chunk));
    asked.on("end", () => {
      const header = (name: string) => String(asked.headers[name] ?? "");
      const ours = buildWebhookSignature(POLICY_SECRET, Buffer.concat(question), header("x-uterm-timestamp"));
      engine.signed = engine.signed !== false && header("x-uterm-signature") === ours;
      const body = Buffer.from(JSON.stringify(engine.decision));
      const timestamp = String(Date.now() / 1000);
      const signature = buildWebhookSignature(POLICY_SECRET, body, timestamp);
      answer.writeHead(engine.status, {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": signature,
        Connection: "close",
      });
      answer.end(body);
    });
  });
  await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening));
  engine.url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/policy`;
  return engine;
}

/** A server on a socket, with the scenario's worker as its one session. */
async function serve(workerId: string, document: { session?: object; top?: object } = {}) {
  typed = [];
  registerConnector("shell", (id, name, config) => new RecordingConnector(id, name, config));
  const engine = await policyEngine();
  const server = bootstrapServer({
    document: {
      auth: JWT_AUTH,
      governance: { policy_webhook_url: engine.url, policy_webhook_secret: POLICY_SECRET },
      sessions: [{ session_id: workerId, connector_type: "shell", input_mode: "hijack", ...document.session }],
      ...document.top,
    },
  });
  await server.runtimes.startAutoStart();
  const running = await serveApp(server.app);
  const token = (who: string): string => {
    const now = Math.trunc(Date.now() / 1000);
    const claims = { sub: who, roles: ["admin"], iss: "provide-uterm", aud: "provide-uterm-server", exp: now + 600 };
    return encodeJwt(claims, JWT_SECRET);
  };
  return {
    ...server,
    engine,
    baseUrl: running.baseUrl,
    token,
    call: async (who: string, method: string, path: string, body?: object) => {
      const answer = await fetch(`${running.baseUrl}${path}`, {
        method,
        headers: { authorization: `Bearer ${token(who)}`, "content-type": "application/json" },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      return { status: answer.status, body: (await answer.json()) as unknown };
    },
    stop: async () => {
      await server.runtimes.stopAll();
      await running.close();
      await engine.close();
    },
  };
}

/** The contract's name for a refusal the approval routes word for people. */
const APPROVAL_ERRORS: Readonly<Record<string, string>> = { "Approval request is not pending": "approval_not_pending" };

/** Hold a command past its deadline, then approve it. */
async function lateApproval({ worker_id: workerId, principal, payload, route }: Input) {
  const server = await serve(workerId);
  try {
    const lease = await server.call("submitter", "POST", `/worker/${workerId}/hijack/acquire`, { lease_s: 60 });
    const { hijack_id: hijackId } = lease.body as { hijack_id: string };
    const send = (keys: string) =>
      server.call("submitter", "POST", `/worker/${workerId}/hijack/${hijackId}/send`, { keys });

    // Its deadline is the moment it is held, so nothing here depends on time.
    server.engine.decision = { action: "hold", timeout_s: 0, request_id: "late" };
    expect((await send(`${payload}\n`)).status).toBe(202);
    const approval = await server.call(principal, "POST", route.replace("{request_id}", "late"));
    const waiting = await server.call(principal, "GET", "/api/approvals");

    // Input arrives in order, so once this has nothing sent before it is on its way.
    server.engine.decision = { action: "allow" };
    expect((await send("after\n")).status).toBe(200);
    await expect.poll(() => typed).toContain("after\n");
    const delivered = typed.slice(0, typed.indexOf("after\n"));

    const { detail } = approval.body as { detail: string };
    const waits = (waiting.body as { id: string }[]).some(({ id }) => id === "late");
    const error = APPROVAL_ERRORS[detail] ?? detail;
    return {
      route: "http",
      status_code: approval.status,
      error,
      approval_expired: server.hub.approvals.get("late")?.status === "timeout" && !waits,
      late_approval_refused: approval.status === 400 && error === "approval_not_pending" && delivered.length === 0,
      delivered_payloads: delivered,
    };
  } finally {
    await server.stop();
  }
}

/** A server whose one session is run by a worker that connects to it. No policy looks on unless it is `governed`. */
async function serveWorker(
  workerId: string,
  {
    governed = false,
    tunnel = false,
    ...top
  }: { governed?: boolean; tunnel?: boolean; [setting: string]: unknown } = {},
) {
  const server = await serve(workerId, {
    session: { auto_start: false },
    top: governed ? top : { governance: {}, ...top },
  });
  const path = (kind: string) => `/ws/${kind}/${workerId}/term`;
  const at = tunnel ? `/tunnel/${workerId}` : path("worker");
  const worker = await WirePeer.dial(server.baseUrl, at, JWT_AUTH.worker_bearer_token);
  if (!tunnel) {
    await worker.type("snapshot_req");
  }
  const dial = (who: string) => WirePeer.dial(server.baseUrl, path("browser"), server.token(who));
  return {
    ...server,
    worker,
    dial,
    /** A browser that has been told all it is told when it joins. */
    join: async (who: string) => {
      const browser = await dial(who);
      const hello = await browser.type("hello");
      await browser.heard();
      return { browser, token: hello.resume_token };
    },
    takeOver: async (browser: WirePeer) => {
      browser.send({ type: "hijack_request" });
      await worker.action("pause");
      await browser.find((frame) => frame.type === "hijack_state" && frame.owner === "me");
    },
  };
}

const isData = (frame: Record<string, unknown>) => frame.type === "data";
const typedIn = (frames: Record<string, unknown>[]) => frames.filter(isData).map(({ data }) => data);
const onBrowser = (seen: object) => ({ route: "browser_websocket", status_code: 101, ...seen });

/** Whether a browser still holds the session. */
async function holds(browser: WirePeer): Promise<boolean> {
  browser.send({ type: "heartbeat" });
  return (await browser.heard()).some(({ type }) => type === "heartbeat_ack");
}

/** Whether a browser gets its session back for `token`. */
async function resumes(browser: WirePeer, token: unknown): Promise<boolean> {
  browser.send({ type: "resume", token });
  return (await browser.heard()).some(({ type, resumed }) => type === "hello" && resumed === true);
}

async function fragments(input: Input) {
  const tunnel = input.transport === "tunnel";
  const server = await serveWorker(input.worker_id, { tunnel });
  try {
    const { browser } = await server.join("alice");
    const typing = input.transport === "browser";
    if (typing) {
      await server.takeOver(browser);
    }
    const [sender, receiver] = typing ? [browser, server.worker] : [server.worker, browser];
    const message = (data: string) => {
      if (tunnel) {
        return encodeFrame(CHANNEL_DATA, new TextEncoder().encode(data));
      }
      return typing ? encodeControlFrame({ type: "input", data }) : encodeTerminalData(data);
    };
    const whole = message(input.payload);
    const size = Math.ceil(whole.length / input.fragment_count);
    let before = 0;
    for (let index = 0; index < input.fragment_count; index += 1) {
      const fin = index === input.fragment_count - 1;
      if (fin) {
        before = typedIn(await receiver.listen()).length;
      }
      sender.socket.send(whole.slice(index * size, (index + 1) * size), { fin });
    }
    const delivered = typedIn(await receiver.listen());
    sender.socket.send(message("X".repeat(input.oversized_bytes)));
    const { code } = await sender.ended;
    return {
      route: `${input.transport}_websocket`,
      status_code: 101,
      fragment_count: input.fragment_count,
      pre_final_actions: before,
      post_final_actions: delivered.length,
      oversized_refused: code === 1009 && typedIn(await receiver.listen()).length === 0,
      delivered_payloads: delivered,
    };
  } finally {
    await server.stop();
  }
}

/** A setup that fails after the browser was registered must not count against its owner. */
async function quota(input: Input) {
  const server = await serveWorker(input.worker_id, { max_connections_per_principal: input.limit });
  try {
    vi.spyOn(server.hub.connections, "activateBrowserBroadcasts").mockRejectedValueOnce(new Error("injected"));
    const failed = await server.dial(input.principal);
    const undone = (await failed.ended).code === 1011;
    const first = await server.join(input.principal);
    const rejected = await (await server.dial(input.principal)).ended;
    await first.browser.close();
    await expect.poll(() => server.hub.registry.get(input.worker_id)?.browsers.size).toBe(0);
    await server.join(input.principal);
    return {
      route: "browser_websocket",
      status_code: rejected.code,
      error: rejected.reason.replaceAll(" ", "_"),
      accepted_connections: 2,
      rejected_connections: 1,
      quota_recovered: true,
      setup_rollback_verified: undone,
    };
  } finally {
    await server.stop();
  }
}

async function governance(input: Input) {
  const server = await serveWorker(input.worker_id, { governed: true });
  try {
    server.engine.decision = { action: input.decision };
    server.engine.status = input.decision === "unavailable" ? 503 : 200;
    const { browser } = await server.join("alice");
    await server.takeOver(browser);
    const line = `${input.payload}\n`;
    browser.send({ type: "input", data: line });
    const refused = (await browser.heard()).find(({ type }) => type === "error");
    const delivered = typedIn(await server.worker.listen()).map((data) => String(data).trimEnd());
    if (refused !== undefined) {
      expect(refused.message).toBe(`Command part blocked by policy: ${line}`);
    }
    const why = input.decision === "unavailable" ? "governance_unavailable" : "policy_denied";
    return onBrowser({
      error: refused === undefined ? null : why,
      policy_decision: (refused !== undefined) === (input.decision === "allow") ? null : input.decision,
      signed_request: server.engine.signed,
      delivered_payloads: delivered,
    });
  } finally {
    await server.stop();
  }
}

async function resuming(input: Input) {
  const server = await serveWorker(input.worker_id);
  try {
    const original = await server.join(input.principal);
    await server.takeOver(original.browser);
    await original.browser.close();
    await server.worker.action("resume");
    if (input.case === "current_owner") {
      const back = await server.join(input.principal);
      const resumed = await resumes(back.browser, original.token);
      await server.worker.action("pause");
      const restored = await holds(back.browser);
      const replay = await server.join(input.principal);
      const replayed = await resumes(replay.browser, original.token);
      return onBrowser({ resume_succeeded: resumed, ownership_restored: restored, replay_rejected: !replayed });
    }
    const successor = await server.join(input.competing_principal);
    await server.takeOver(successor.browser);
    const stale = await server.join(input.principal);
    const resumed = await resumes(stale.browser, original.token);
    const kept = (await holds(successor.browser)) && !(await holds(stale.browser));
    return onBrowser({ resume_succeeded: resumed, competing_owner_preserved: kept });
  } finally {
    await server.stop();
  }
}

async function stepByAnother(input: Input) {
  const server = await serveWorker(input.worker_id);
  try {
    const { browser: owner } = await server.join(input.owner);
    const { browser: other } = await server.join(input.non_owner);
    await server.takeOver(owner);
    other.send({ type: "hijack_step" });
    await other.heard();
    const stepped = (await server.worker.listen()).some(({ action }) => action === "step");
    const kept = await holds(owner);
    // The owner's own step does reach the worker.
    owner.send({ type: "hijack_step" });
    await server.worker.action("step");
    return onBrowser({ non_owner_refused: !stepped && kept });
  } finally {
    await server.stop();
  }
}

async function handoff(input: Input) {
  const server = await serveWorker(input.worker_id);
  try {
    const { browser: outgoing } = await server.join(input.outgoing_owner);
    await server.takeOver(outgoing);
    const { browser: incoming } = await server.join(input.incoming_owner);
    outgoing.send({ type: "hijack_release" });
    await server.worker.action("resume");
    const released = await outgoing.find(({ type, hijacked }) => type === "hijack_state" && hijacked === false);
    await server.takeOver(incoming);
    await outgoing.find(({ type, owner }) => type === "hijack_state" && owner === "other");
    const typing = { type: "input", data: input.payload };
    outgoing.send(typing);
    await outgoing.heard();
    const stale = typedIn(await server.worker.listen());
    incoming.send(typing);
    const accepted = (await server.worker.find(isData)).data;
    return onBrowser({
      handoff_completed: released.owner === null,
      stale_owner_refused: stale.length === 0,
      successor_owner_accepted: accepted === input.payload,
      delivered_payloads: [...stale, accepted, ...typedIn(await server.worker.listen())],
    });
  } finally {
    await server.stop();
  }
}

const OPERATIONS: Readonly<Record<string, (input: Input) => Promise<Record<string, unknown>>>> = {
  approval_expiry: lateApproval,
  browser_quota: quota,
  fragment_message: fragments,
  governed_input: governance,
  non_owner_hijack_step: stepByAnother,
  owner_handoff: handoff,
  resume_ownership: resuming,
};

/** Ask for a WebSocket at `path`, and give the status the server answers with. */
function upgrade(baseUrl: string, path: string, token: string): Promise<number> {
  return new Promise((resolve, reject) => {
    const asking = request(`${baseUrl}${path}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Connection: "Upgrade",
        Upgrade: "websocket",
        "Sec-WebSocket-Version": "13",
        "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==", // pragma: allowlist secret
      },
    });
    const answered = ({ statusCode }: { statusCode?: number | undefined }) => {
      asking.destroy();
      resolve(statusCode as number);
    };
    asking.on("response", answered).on("upgrade", answered).on("error", reject).end();
  });
}

describe("the shared session-lifecycle contract", () => {
  it("is met by the running server in every scenario it claims", async () => {
    const observations: Record<string, unknown>[] = [];
    for (const { id, input, expected, backends } of claimed(true)) {
      const play = OPERATIONS[input.operation];
      if (play === undefined) {
        throw new Error(`no adapter for ${input.operation}`);
      }
      const { status } = backends.typescript;
      const observation = { ...contract.result_defaults, ...(await play(input)), id, status };
      observations.push(observation);
      if (outputPath === undefined) {
        expect(observation).toEqual({
          ...contract.result_defaults,
          ...expected,
          ...backends.typescript.expected,
          id,
          status,
        });
      }
    }
    expect(observations).not.toHaveLength(0);
    if (outputPath !== undefined) {
      writeFileSync(outputPath, `${JSON.stringify(observations, null, 2)}\n`, "utf8");
    }
  });

  it("claims every scenario whose route the running server has", async () => {
    // Or a route that is added leaves its scenario unplayed.
    const server = await serve("w1");
    try {
      const answers = claimed(false).map(async ({ id, input }) => {
        const path = input.route.replace("{worker_id}", "w1");
        return [id, await upgrade(server.baseUrl, path, server.token("admin"))];
      });
      expect(await Promise.all(answers)).toEqual(claimed(false).map(({ id }) => [id, 404]));
    } finally {
      await server.stop();
    }
  });
});
