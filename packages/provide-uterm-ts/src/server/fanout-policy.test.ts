//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the policy engine is asked about a command for a group, and what its answer decides. */

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { WebhookFanOutPolicyGate } from "./fanout-policy.ts";
import type { PolicyWebhookOptions } from "./policy-webhook.ts";

const { governance_answers: answers } = loadGolden<{
  governance_answers: {
    now: number;
    cases: {
      name: string;
      secret: string | null;
      status: number;
      headers: Record<string, string>;
      body: string;
      outcome: { fanout: string };
    }[];
  };
}>("security_identity_golden.json");

const { answer_limit: limits, secret: SECRET } = loadGolden<{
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

const CONTEXT = {
  worker_id: "group:g1",
  client_id: "alice",
  tenant_id: "acme",
  role: "admin",
  action: "fanout_send",
  metadata: { is_fanout: true, group_id: "g1" },
};

function gate(more: Partial<PolicyWebhookOptions> = {}): WebhookFanOutPolicyGate {
  return new WebhookFanOutPolicyGate({
    url: "https://ops.example/policy",
    timeoutS: 5,
    now: () => answers.now,
    resolve: async () => ["93.184.216.34"],
    dial: wire.dialler(true),
    ca: wire.ca,
    ...more,
  });
}

describe("a command for a group", () => {
  it("is shown without its secrets, with the group it is for", async () => {
    wire.answer = () => ({ body: '{"action": "allow"}' });
    const command = "mysql password=hunter2 x\n"; // pragma: allowlist secret
    expect((await gate().interceptFanout(command, CONTEXT, "g1")).action).toBe("allow");
    expect(wire.arrived.map(({ body }) => JSON.parse(body))).toEqual([
      {
        worker_id: "group:g1",
        client_id: "alice",
        tenant_id: "acme",
        session_tenant_id: null,
        role: "admin",
        command: "mysql [PASSWORD_REDACTED] x\n",
        group_id: "g1",
        metadata: { is_fanout: true, group_id: "g1" },
      },
    ]);
  });

  it.each([
    [{ action: "allow" }, "allow", undefined],
    [{ action: "hold" }, "hold", undefined],
    [{ action: "deny", reason: "frozen" }, "deny", "frozen"],
    // Only the input policy may be answered this way.
    [{ allow: true }, "deny", undefined],
    [[], "deny", undefined],
  ])("goes by the answer: %j", async (answer, action, reason) => {
    wire.answer = () => ({ body: JSON.stringify(answer) });
    const decision = await gate().interceptFanout("ls", CONTEXT, "g1");
    expect([decision.action, decision.reason]).toEqual([action, reason]);
  });

  it.each(answers.cases)("goes by the webhook's own answers only: $name", async (row) => {
    const { secret, status, headers, body, outcome } = row;
    wire.answer = () => ({ status, headers, body });
    const asked = gate({ secret: secret ?? undefined });
    expect((await asked.interceptFanout("ls", CONTEXT, "g1")).action).toBe(outcome.fanout);
  });

  const rows = limits.filter(({ webhook }) => webhook === "fanout_policy");

  it("replays every row", () => {
    expect(rows).toHaveLength(3);
    expect(answers.cases).toHaveLength(7);
  });

  it.each(rows)("reads an answer of $padded_to bytes: $taken", async ({ body, padded_to, taken }) => {
    const content = body.padEnd(padded_to);
    const timestamp = String(answers.now);
    wire.answer = () => ({
      headers: {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": buildWebhookSignature(SECRET, Buffer.from(content), timestamp),
      },
      body: content,
    });
    const { action } = await gate({ secret: SECRET }).interceptFanout("ls", CONTEXT, "g1");
    expect(action).toBe(taken ? "allow" : "deny");
  });
});
