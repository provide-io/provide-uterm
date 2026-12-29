//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { loadGolden, loadSpec } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { type SpawnWebhook, webhookPolicy } from "./spawn-policy.ts";

interface PolicyRow {
  name?: string;
  status?: number;
  headers: Record<string, string>;
  body: string;
  padded_to?: number;
  requests?: number;
  allowed: boolean;
}

const golden = loadGolden<{
  spawn_policy: PolicyRow[];
  spawn_policy_signed: { now: number; secret: string; cases: PolicyRow[] };
}>("security_platform_golden.json");

const wire = new OutboundWire(["policy.example", "93.184.216.34"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const QUESTION = { agent_id: "agent_1", config_path: "c.yaml", raw_config: { k: "é<v>", a: 1 } };

/** Ask a webhook, and look at what is logged. */
async function ask(more: Partial<SpawnWebhook> = {}, question = QUESTION) {
  const { logger, events } = recording();
  const policy = webhookPolicy({
    url: "https://policy.example/spawn",
    secret: "",
    timeoutS: 5,
    now: () => golden.spawn_policy_signed.now,
    logger,
    resolve: async () => ["93.184.216.34"],
    dial: wire.dialler(true),
    ca: wire.ca,
    ...more,
  });
  return { allowed: await policy(question), failures: events("spawn_policy_webhook_failed") };
}

describe("the webhook that is asked before an agent is started", () => {
  it("is asked with the very bytes that are signed", async () => {
    await ask({ secret: "sec" }); // pragma: allowlist secret
    const body = '{"agent_id":"agent_1","config_path":"c.yaml","raw_config":{"a":1,"k":"\\u00e9<v>"}}';
    expect(wire.arrived).toMatchObject([
      {
        method: "POST",
        target: "/spawn",
        body,
        headers: {
          "content-type": "application/json",
          "x-signature": "sha256=1c48ae104174a61d23c2d8ed8ee76fde2a59305d6f7b2ea4b1a0c4c5b64da31e",
        },
      },
    ]);
  });

  it("is sent no signature without a secret", async () => {
    await ask();
    expect(wire.arrived[0]?.headers).not.toHaveProperty("x-signature");
  });

  it.each(golden.spawn_policy)("answers as the reference reads it: $status $body $padded_to", async (row) => {
    wire.answer = () => ({
      status: row.status as number,
      headers: row.headers,
      body: row.body.padEnd(row.padded_to as number),
    });
    expect((await ask()).allowed).toBe(row.allowed);
    expect(wire.arrived).toHaveLength(row.requests as number);
  });

  it.each(golden.spawn_policy_signed.cases)("has to sign its answer: $name", async ({ headers, body, allowed }) => {
    wire.answer = () => ({ headers, body });
    expect((await ask({ secret: golden.spawn_policy_signed.secret })).allowed).toBe(allowed);
  });

  it("keeps the policy destination out of diagnostics", async () => {
    const { path, policy_event } = loadSpec<{ path: string; policy_event: string }>("manager_diagnostics.json");
    const { logger, events } = recording();
    const policy = webhookPolicy({
      url: `https://policy.example${path}`,
      logger,
      timeoutS: 2,
      secret: "",
      now: () => 0,
    });
    expect(await policy({ ...QUESTION, raw_config: { since: new Date(0) } })).toBe(false);
    expect(events(policy_event)).toEqual([{ error: "Error" }]);
    expect(wire.arrived).toEqual([]);
  });

  it("says no when it cannot be asked, and does not say its secrets", async () => {
    const url = "https://ops:hunter2@169.254.169.254/in?key=hunter2"; // pragma: allowlist secret
    const { allowed, failures } = await ask({ url });
    expect(allowed).toBe(false);
    expect(failures).toHaveLength(1);
    expect(failures).toEqual([{ error: "Error" }]);
    expect(JSON.stringify(failures)).not.toContain("hunter2");
  });

  it.each([
    [{ since: new Date(0) }],
    [{ deep: [{ names: new Set(["a"]) }] }],
    [{ key: new Uint8Array(2) }],
    [{ share: Number.NaN }],
  ])("says no to what it cannot put as JSON: %o", async (raw_config) => {
    expect(await ask({}, { ...QUESTION, raw_config } as never)).toMatchObject({ allowed: false, failures: [{}] });
    expect(wire.arrived).toEqual([]);
  });
});
