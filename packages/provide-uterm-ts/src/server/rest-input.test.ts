//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the holder of a lease types goes past the input policy first.
 *
 * Asked of a running server whose configuration names a policy engine, which is
 * a real endpoint here: nothing between the two is stood in for.
 */

import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, describe, expect, it, onTestFinished } from "vitest";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import { anonymousPrincipal } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { FakeSocket } from "../testing/socket-harness.ts";
import { bootstrapServer } from "./bootstrap.ts";
import type { InputDecision, InputPolicyContext, InputPolicyGate } from "./input-policy.ts";
import { splitCommand } from "./rest-input.ts";
import { SessionHub } from "./session-hub.ts";
import { BrowserPeer } from "./ws/browser-peer.ts";

interface Step {
  action: "send" | "approve" | "reject" | "retake";
  keys?: string;
  status?: number;
  answer?: Record<string, unknown>;
  delivered?: boolean;
  detail?: string | null;
  typed: string;
}

const { hijack_send_policy: cases } = loadGolden<{ hijack_send_policy: { name: string; steps: Step[] }[] }>(
  "security_requests_golden.json",
);

const BASE = "http://127.0.0.1:0";
const SESSION = { session_id: "one", connector_type: "shell", auto_start: true, input_mode: "hijack" };

/** The corpus' own policy: `rm` is denied, `sudo` is held, the rest is allowed. */
const decide = (data: string) => (data.includes("rm") ? "deny" : data.includes("sudo") ? "hold" : "allow");

let engine: Server;
let engineUrl: string;
const asked: Record<string, unknown>[] = [];

beforeAll(async () => {
  engine = createServer(async (request, response) => {
    const chunks: Buffer[] = [];
    for await (const chunk of request) {
      chunks.push(chunk as Buffer);
    }
    const question = JSON.parse(Buffer.concat(chunks).toString()) as { data: string };
    asked.push(question);
    response.end(JSON.stringify({ action: decide(question.data) }));
  });
  await new Promise<void>((resolve) => engine.listen(0, "127.0.0.1", resolve));
  engineUrl = `http://127.0.0.1:${(engine.address() as AddressInfo).port}/policy`;
});
afterAll(async () => {
  const closed = new Promise<void>((resolve) => engine.close(() => resolve()));
  engine.closeAllConnections();
  await closed;
});

/** A server, a lease on its one session, and everything typed into it. */
async function held(options: { governance?: Record<string, unknown>; inputPolicy?: InputPolicyGate } = {}) {
  let now = 1_700_000_000;
  const { governance = { policy_webhook_url: engineUrl }, inputPolicy } = options;
  const server = bootstrapServer({
    authMode: "dev_token",
    document: { sessions: [SESSION], governance, rest_send_rate_limit_per_sec: 1000 },
    now: () => now,
    inputPolicy,
  });
  onTestFinished(async () => {
    await server.runtimes.stopAll();
    expect(server.registry.status("one")?.lifecycle_state).toBe("stopped");
  });
  await server.runtimes.startAutoStart();
  const received: string[] = [];
  const state = server.hub.registry.get("one");
  if (state === undefined) {
    throw new Error("the session did not start");
  }
  state.workerWs = { sendText: async (payload) => void received.push(payload) };

  const call = async (verb: string, body: Record<string, unknown>) => {
    const response = await server.app.handle(
      new Request(`${BASE}/worker/one/hijack/${verb}`, {
        method: "POST",
        headers: { Authorization: `Bearer ${server.token}`, "content-type": "application/json" },
        body: JSON.stringify(body),
      }),
    );
    return { status: response.status, body: (await response.json()) as Record<string, unknown> };
  };
  let lease = "";
  const take = async () => {
    lease = (await call("acquire", { owner: "alice", lease_s: 600 })).body.hijack_id as string;
  };
  await take();
  return {
    ...server,
    state,
    take,
    /** Drop the lease and take another. */
    retake: async () => {
      await call(`${lease}/release`, {});
      await take();
    },
    later: (seconds: number) => {
      now += seconds;
    },
    send: (keys: string) => call(`${lease}/send`, { keys }),
    typed: () =>
      received
        .flatMap((payload) => new ControlFrameDecoder().feed(payload))
        .map((event) => ("data" in event ? event.data : ""))
        .join(""),
    events: () => [...state.events].map(({ type, data }) => ({ type, data })),
  };
}

describe("typing through a lease", () => {
  it("replays every case", () => expect(cases).toHaveLength(8));

  it.each(cases)("$name", async ({ steps }) => {
    const server = await held();
    let pending = "";
    for (const step of steps) {
      if (step.action === "send") {
        const { status, body } = await server.send(step.keys as string);
        pending = (body.request_id as string | undefined) ?? pending;
        const shown = Object.fromEntries(
          ["ok", "status", "error", "sent"].filter((key) => key in body).map((key) => [key, body[key]]),
        );
        expect([status, shown]).toEqual([step.status, step.answer]);
      } else if (step.action === "retake") {
        await server.retake();
      } else {
        const { delivered, detail } = await server.hub.approvalFlow.resolve("one", pending, step.action === "approve");
        expect({ delivered, detail: detail ?? null }).toEqual({ delivered: step.delivered, detail: step.detail });
      }
      expect(server.typed()).toBe(step.typed);
    }
  });

  it("tells the policy who types", async () => {
    const server = await held();
    asked.length = 0;
    await server.send("ls\n");
    expect(asked).toEqual([
      {
        worker_id: "one",
        client_id: "dev-user",
        tenant_id: null,
        session_tenant_id: null,
        role: "admin",
        action: "input",
        data: "ls\n",
        metadata: { principal: { subject_id: "dev-user", roles: ["admin"] } },
      },
    ]);
  });

  it("asks nobody when no policy is configured", async () => {
    const server = await held({ governance: {} });
    asked.length = 0;
    expect((await server.send("rm")).body).toMatchObject({ ok: true, sent: "rm" });
    expect(asked).toEqual([]);
  });

  it("types nothing when the policy cannot be reached", async () => {
    const closed = createServer();
    await new Promise<void>((resolve) => closed.listen(0, "127.0.0.1", resolve));
    const { port } = closed.address() as AddressInfo;
    await new Promise((resolve) => closed.close(resolve));
    const server = await held({ governance: { policy_webhook_url: `http://127.0.0.1:${port}/` } });
    expect((await server.send("ls\n")).status).toBe(403);
    expect(server.typed()).toBe("");
  });
});

/** A policy that answers whatever it is told to, and may do something first. */
class Scripted implements InputPolicyGate {
  readonly seen: [string, InputPolicyContext][] = [];
  answer: InputDecision = { action: "allow", timeoutS: 60 };
  meanwhile: () => void = () => {};
  async interceptInput(data: string, context: InputPolicyContext): Promise<InputDecision> {
    this.seen.push([data, context]);
    this.meanwhile();
    return this.answer;
  }
}

describe("a line that waits", () => {
  it("is refused when it grows too long, and forgotten", async () => {
    const server = await held({ inputPolicy: new Scripted() });
    const { maxInputChars: most, maxBufferChars: mostOfALine } = server.hub;
    // Characters are counted, not the halves of one.
    const piece = "\u{1f511}".repeat(most);
    for (let sent = most; sent <= mostOfALine; sent += most) {
      expect((await server.send(piece)).status).toBe(202);
    }
    expect(await server.send("x")).toEqual({ status: 400, body: { error: "Input too long." } });
    expect((await server.send("ls\n")).body.sent).toBe("ls\n");
  });

  it("goes with its lease", async () => {
    const server = await held({ inputPolicy: new Scripted() });
    await server.send("sud");
    await server.retake();
    expect((await server.send("o\n")).body.sent).toBe("o\n");
  });

  it("is judged part by part, and whole when it is one command", async () => {
    const policy = new Scripted();
    const server = await held({ inputPolicy: policy });
    await server.send("a; b && c\n");
    await server.send(" ls \n");
    expect(policy.seen.map(([data]) => data)).toEqual(["a", "b", "c", " ls \n"]);
  });
});

describe("a command that waits for approval", () => {
  const holding = async (more: Partial<InputDecision> = {}) => {
    const policy = new Scripted();
    policy.answer = { action: "hold", timeoutS: 60, ...more };
    return { policy, server: await held({ inputPolicy: policy }) };
  };

  it("is known by the policy's name for it, or one of its own", async () => {
    const named = await holding({ requestId: "r1", timeoutS: 5 });
    expect(await named.server.send("ls\n")).toEqual({
      status: 202,
      body: { ok: false, status: "approval_required", request_id: "r1", expires_at: 1_700_000_005 },
    });
    expect(named.server.hub.approvals.get("r1")).toMatchObject({
      workerId: "one",
      submitterId: "dev-user",
      command: "ls\n",
      status: "pending",
      createdAt: 1_700_000_000,
    });
    const { server } = await holding({ requestId: "" });
    expect((await server.send("ls\n")).body.request_id).toMatch(/^[0-9a-f-]{36}$/);
  });

  it("is refused under a name that is taken", async () => {
    const { server, policy } = await holding({ requestId: "r1" });
    await server.send("ls\n");
    await server.hub.approvalFlow.resolve("one", "r1", false);
    expect(await server.send("ls\n")).toEqual({ status: 409, body: { error: "Approval request ID collision." } });
    // Which leaves the lease free.
    policy.answer = { action: "allow", timeoutS: 60 };
    expect((await server.send("ls\n")).status).toBe(200);
  });

  it("does not wait for a lease that went while the policy was asked", async () => {
    const { server, policy } = await holding();
    policy.meanwhile = () => {
      server.state.hijackSession = undefined;
    };
    const gone = { status: 404, body: { error: "Invalid or expired hijack session." } };
    expect(await server.send("ls\n")).toEqual(gone);
    await server.take();
    // And neither does half a line.
    policy.answer = { action: "allow", timeoutS: 60 };
    expect(await server.send("ls")).toEqual(gone);
    await server.take();
    expect(await server.send("ls\n")).toEqual(gone);
    expect(server.typed()).toBe("");
  });

  it("does not outlive its time, after which the lease can type again", async () => {
    const { server, policy } = await holding({ requestId: "r1", timeoutS: 5 });
    await server.send("ls\n");
    server.later(5);
    expect((await server.send("pwd\n")).status).toBe(409);
    server.later(1);
    policy.answer = { action: "allow", timeoutS: 60 };
    expect((await server.send("pwd\n")).body.sent).toBe("pwd\n");
    expect(await server.hub.approvalFlow.resolve("one", "r1", true)).toEqual({
      delivered: false,
      detail: "approval_not_pending",
    });
    expect(server.typed()).toBe("pwd\n");
    expect(server.events()).toContainEqual({
      type: "approval_resolved",
      data: { request_id: "r1", outcome: "timeout", detail: "expired" },
    });
  });

  it("is told it is late when it is approved late", async () => {
    const { server } = await holding({ requestId: "r1", timeoutS: 5 });
    await server.send("ls\n");
    server.later(5);
    expect(await server.hub.approvalFlow.resolve("one", "r1", true)).toEqual({
      delivered: false,
      detail: "approval_not_pending",
    });
    expect(server.state.hijackSession?.awaitingApproval).toBeUndefined();
    expect(server.typed()).toBe("");
  });

  it("is decided once, and only for the worker it was typed at", async () => {
    const { server } = await holding({ requestId: "r1" });
    await server.send("ls\n");
    const { hub } = server;
    expect(await hub.approvalFlow.resolve("one", "r2", true)).toEqual({
      delivered: false,
      detail: "approval_not_found",
    });
    expect(await hub.approvalFlow.resolve("two", "r1", true)).toEqual({
      delivered: false,
      detail: "approval_mismatch",
    });
    const both = await Promise.all([
      hub.approvalFlow.resolve("one", "r1", true),
      hub.approvalFlow.resolve("one", "r1", true),
    ]);
    expect(both).toEqual([{ delivered: true }, { delivered: false, detail: "approval_not_pending" }]);
    expect(server.typed()).toBe("ls\n");
    expect(hub.approvals.get("r1")?.status).toBe("approved");
    expect(server.events()).toContainEqual({
      type: "approval_resolved",
      data: { request_id: "r1", outcome: "approved", detail: null },
    });
  });

  it("is refused when the worker has gone, and the lease can type again", async () => {
    const { server } = await holding({ requestId: "r1" });
    await server.send("ls\n");
    server.state.workerWs = undefined;
    expect(await server.hub.approvalFlow.resolve("one", "r1", true)).toEqual({ delivered: false, detail: "no_worker" });
    expect(server.hub.approvals.get("r1")?.status).toBe("refused");
    expect(server.state.hijackSession?.awaitingApproval).toBeUndefined();
    expect(server.events()).toContainEqual({
      type: "approval_resolved",
      data: { request_id: "r1", outcome: "refused", detail: "no_worker" },
    });
  });

  it("tells whoever watches", async () => {
    const { server } = await holding({ requestId: "r1" });
    const told: Record<string, unknown>[] = [];
    const watching = new FakeSocket();
    watching.sendText = async (payload) => void told.push(...frames(payload));
    server.state.browsers.set(new BrowserPeer(watching, { principal: anonymousPrincipal() }), "viewer");
    await server.send("ls\n");
    await server.hub.approvalFlow.resolve("one", "r1", false);
    expect(told).toEqual([
      { type: "approval_pending", command: "ls\n", request_id: "r1", expires_at: 1_700_000_060 },
      { type: "approval_resolved", outcome: "rejected", request_id: "r1", detail: null },
    ]);
  });
});

/** The control frames in one message. */
function frames(payload: string): Record<string, unknown>[] {
  return new ControlFrameDecoder().feed(payload).flatMap((event) => ("control" in event ? [event.control] : []));
}

describe("telling the commands of a line apart", () => {
  it.each([
    ["", []],
    ["ls", ["ls"]],
    ["a;b && c || d | e", ["a", "b", "c", "d", "e"]],
    [";; a ;", ["a"]],
    ["echo 'a;b' \"c|d\" e\\;f", ["echo 'a;b' \"c|d\" e\\;f"]],
    ["echo 'a\\';b", ["echo 'a\\'", "b"]],
    ['echo "it\'s";b', ['echo "it\'s"', "b"]],
    ["echo '\"';b", ["echo '\"'", "b"]],
    ['echo "a\\";b";c', ['echo "a\\";b"', "c"]],
    ["sleep 1 & ls", ["sleep 1 & ls"]],
  ])("%j", (line, commands) => {
    expect(splitCommand(line)).toEqual(commands);
  });
});

describe("a hub on its own", () => {
  it("has no policy unless it is given one", () => expect(new SessionHub().inputPolicy).toBeUndefined());
});
