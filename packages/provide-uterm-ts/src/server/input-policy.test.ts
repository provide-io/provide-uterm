//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The operator's policy engine: how it is asked, and which of its answers count. */

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { buildWebhookSignature, verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { type InputPolicyContext, WebhookInputPolicyGate } from "./input-policy.ts";
import type { PolicyWebhookOptions } from "./policy-webhook.ts";

const { operator_webhooks: targets } = loadGolden<{
  operator_webhooks: {
    name: string;
    url: string;
    resolved: string[] | null;
    unreachable: string[];
    dials: { address: string; port: number }[];
  }[];
}>("security_connectors_golden.json");

const { governance_answers: answers } = loadGolden<{
  governance_answers: {
    now: number;
    cases: {
      name: string;
      secret: string | null;
      status: number;
      headers: Record<string, string>;
      body: string;
      outcome: { input: string };
    }[];
  };
}>("security_identity_golden.json");

const { answer_limit: limits, secret: limitSecret } = loadGolden<{
  answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
  secret: string;
}>("webhookanswers_golden.json");

const wire = new OutboundWire(["ops.example", "93.184.216.34"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const NOW = 1_700_000_000;
const SECRET = "webhook-signing-secret"; // pragma: allowlist secret
const ALICE: InputPolicyContext = {
  workerId: "w1",
  clientId: "alice",
  tenantId: "acme",
  sessionTenantId: "globex",
  role: "admin",
  action: "input",
  metadata: { principal: { subject_id: "alice", roles: ["admin"] } },
};

function gate(more: Partial<PolicyWebhookOptions> = {}): WebhookInputPolicyGate {
  return new WebhookInputPolicyGate({
    url: "https://ops.example/policy",
    timeoutS: 5,
    now: () => NOW,
    resolve: async () => ["93.184.216.34"],
    dial: wire.dialler(true),
    ca: wire.ca,
    ...more,
  });
}

/** Have the engine answer `body` to everything. */
function answering(body: unknown): void {
  wire.answer = () => ({ body: typeof body === "string" ? body : JSON.stringify(body) });
}

describe("how long an answer of the policy engine may be", () => {
  // The one webhook of these that this server asks.
  const rows = limits.filter(({ webhook }) => webhook === "input_policy");

  it("replays every row", () => expect(rows).toHaveLength(3));

  it.each(rows)("$padded_to bytes: $taken", async ({ body, padded_to, taken }) => {
    const content = body.padEnd(padded_to);
    const timestamp = String(NOW);
    wire.answer = () => ({
      headers: {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": buildWebhookSignature(limitSecret, Buffer.from(content), timestamp),
      },
      body: content,
    });
    const { action } = await gate({ secret: limitSecret }).interceptInput("ls", ALICE);
    expect(action).toBe(taken ? "allow" : "deny");
    expect(wire.arrived).toHaveLength(1);
  });
});

describe("where the policy engine is asked", () => {
  it("replays every row", () => expect(targets).toHaveLength(5));

  it.each(targets)("$name", async ({ url, resolved, unreachable, dials }) => {
    answering({ action: "allow" });
    for (const address of unreachable) {
      wire.unreachable.add(address);
    }
    const asked = gate({ url, dial: wire.dialler(url.startsWith("https:")), resolve: async () => resolved ?? [] });
    const { action } = await asked.interceptInput("ls", ALICE);
    expect(wire.dialled).toEqual(dials.map(({ address, port }) => ({ address, port })));
    expect(action).toBe(dials.some(({ address }) => !unreachable.includes(address)) ? "allow" : "deny");
  });

  it("goes through the egress proxy when there is one", async () => {
    answering({ action: "allow" });
    wire.proxyPort = 3128;
    const proxied = gate({
      egressProxyUrl: "http://proxy.example:3128",
      resolve: async (host) => (host === "proxy.example" ? ["10.9.9.9"] : []),
    });
    expect((await proxied.interceptInput("ls", ALICE)).action).toBe("allow");
    expect(wire.dialled).toEqual([{ address: "10.9.9.9", port: 3128 }]);
    expect(wire.arrived.map(({ at, target }) => [at, target])).toEqual([
      ["proxy", "ops.example:443"],
      ["endpoint", "/policy"],
    ]);
  });
});

describe("what the policy engine is asked", () => {
  it("is told who types what, less the secrets in it", async () => {
    answering({ action: "allow" });
    await gate().interceptInput("mysql password=hunter2 x\n", ALICE); // pragma: allowlist secret
    const [asked] = wire.arrived;
    expect(JSON.parse(asked?.body as string)).toEqual({
      worker_id: "w1",
      client_id: "alice",
      tenant_id: "acme",
      session_tenant_id: "globex",
      role: "admin",
      action: "input",
      data: "mysql [PASSWORD_REDACTED] x\n",
      metadata: { principal: { subject_id: "alice", roles: ["admin"] } },
    });
    expect(asked?.headers["content-type"]).toBe("application/json");
    expect(asked?.headers).not.toHaveProperty("x-uterm-signature");
  });

  it("can check who asks", async () => {
    for (const now of [() => NOW, undefined]) {
      wire.reset();
      await gate({ secret: SECRET, now }).interceptInput("ls", ALICE);
      const { body, headers } = wire.arrived[0] as (typeof wire.arrived)[number];
      expect(
        verifyWebhookSignature(
          SECRET,
          Buffer.from(body),
          headers["x-uterm-signature"] as string,
          headers["x-uterm-timestamp"] as string,
          now === undefined ? {} : { now: now() },
        ),
      ).toBe(true);
    }
  });
});

describe("what an answer decides", () => {
  it.each([
    [{ action: "allow" }, { action: "allow", timeoutS: 60 }],
    [
      { action: "deny", reason: "no" },
      { action: "deny", timeoutS: 60, reason: "no" },
    ],
    [
      { action: "hold", request_id: "r1", timeout_s: 5 },
      { action: "hold", requestId: "r1", timeoutS: 5 },
    ],
    [
      { action: "hold", request_id: null, reason: null, timeout_s: "7" },
      { action: "hold", timeoutS: 7 },
    ],
    [{ allow: true }, { action: "allow", timeoutS: 60 }],
    [{ allow: "true" }, { action: "deny", timeoutS: 60 }],
    [{}, { action: "deny", timeoutS: 60 }],
    // Not decisions, whatever else they say.
    [
      { action: "permit", allow: true },
      { action: "deny", timeoutS: 60 },
    ],
    [
      { action: "allow", timeout_s: 1.5 },
      { action: "deny", timeoutS: 60 },
    ],
    [
      { action: "allow", request_id: 5 },
      { action: "deny", timeoutS: 60 },
    ],
    [
      { action: "allow", reason: 5 },
      { action: "deny", timeoutS: 60 },
    ],
    ["[]", { action: "deny", timeoutS: 60 }],
    ["null", { action: "deny", timeoutS: 60 }],
    ["not JSON", { action: "deny", timeoutS: 60 }],
  ])("%j", async (answer, decision) => {
    answering(answer);
    expect(await gate().interceptInput("ls", ALICE)).toEqual(decision);
  });
});

describe("whose answer it is", () => {
  it("replays every case", () => expect(answers.cases).toHaveLength(7));

  it.each(answers.cases)("$name", async ({ secret, status, headers, body, outcome }) => {
    wire.answer = () => ({ status, headers, body });
    const asked = gate({ secret: secret ?? undefined, now: () => answers.now });
    expect((await asked.interceptInput("ls", ALICE)).action).toBe(outcome.input);
  });

  it("takes any 200 when the secret is blank, which nothing can be signed with", async () => {
    answering({ action: "allow" });
    expect((await gate({ secret: " " }).interceptInput("ls", ALICE)).action).toBe("allow");
  });
});
