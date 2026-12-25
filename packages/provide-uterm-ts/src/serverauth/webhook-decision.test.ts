//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { buildWebhookSignature, verifyWebhookSignature, webhookAllows } from "./index.ts";

interface WebhookGolden {
  webhook_allow: { name: string; body: string; allowed: boolean }[];
  webhook_timestamps: {
    secret: string;
    body: string;
    now: number;
    cases: { timestamp: string; signature: string; verifies: boolean }[];
  };
}

const golden = loadGolden<WebhookGolden>("security_identity_golden.json");

describe("a decision a webhook answers with", () => {
  it.each(golden.webhook_allow)("$name", ({ body, allowed }) => {
    expect(webhookAllows(body)).toBe(allowed);
  });

  it("is a refusal when it is null", () => expect(webhookAllows("null")).toBe(false));
});

describe("the instant a webhook signature names", () => {
  const { secret, now: at, cases } = golden.webhook_timestamps;
  const body = new TextEncoder().encode(golden.webhook_timestamps.body);

  it.each(cases)("$timestamp", ({ timestamp, signature, verifies }) => {
    expect(buildWebhookSignature(secret, body, timestamp)).toBe(signature);
    expect(verifyWebhookSignature(secret, body, signature, timestamp, { now: at })).toBe(verifies);
  });

  it("is written as Python's float reads it", () => {
    // `float("0x6553f100")` raises, where `Number` reads 1700000000.
    const hex = `0x${at.toString(16)}`;
    const signature = buildWebhookSignature(secret, body, hex);
    expect(verifyWebhookSignature(secret, body, signature, hex, { now: at })).toBe(false);
  });
});
