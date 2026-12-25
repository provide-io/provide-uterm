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
import { describe, expect, it } from "vitest";
import { registerConnector, ShellSessionConnector, type WorkerMessage } from "../connectors/index.ts";
import { buildWebhookSignature, encodeJwt } from "../serverauth/index.ts";
import { SPEC_DIR } from "../testing/golden.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { serveApp } from "./node-http.ts";

interface Claim {
  status: "served" | "unsupported" | "unserved";
  expected: Record<string, unknown>;
}

interface Scenario {
  id: string;
  input: { operation: string; route: string; worker_id: string; principal: string; payload: string };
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

const JWT_SECRET = "uterm-test-secret-32-byte-minimum-key"; // pragma: allowlist secret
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
    url: "",
    close: () => new Promise<void>((done) => server.close(() => done())),
  };
  const server = createServer((asked, answer) => {
    asked.resume().on("end", () => {
      const body = Buffer.from(JSON.stringify(engine.decision));
      const timestamp = String(Date.now() / 1000);
      const signature = buildWebhookSignature(POLICY_SECRET, body, timestamp);
      answer.writeHead(200, { "X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature, Connection: "close" });
      answer.end(body);
    });
  });
  await new Promise<void>((listening) => server.listen(0, "127.0.0.1", listening));
  engine.url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/policy`;
  return engine;
}

/** A server on a socket, with the scenario's worker as its one session. */
async function serve(workerId: string) {
  typed = [];
  registerConnector("shell", (id, name, config) => new RecordingConnector(id, name, config));
  const engine = await policyEngine();
  const server = bootstrapServer({
    document: {
      auth: { mode: "jwt", jwt_public_key_pem: JWT_SECRET },
      governance: { policy_webhook_url: engine.url, policy_webhook_secret: POLICY_SECRET },
      sessions: [{ session_id: workerId, connector_type: "shell", input_mode: "hijack" }],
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
async function lateApproval({ worker_id: workerId, principal, payload, route }: Scenario["input"]) {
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

const OPERATIONS: Readonly<Record<string, (input: Scenario["input"]) => Promise<Record<string, unknown>>>> = {
  approval_expiry: lateApproval,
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
