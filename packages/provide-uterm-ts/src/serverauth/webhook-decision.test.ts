//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { buildWebhookSignature, responseSignatureOk, verifyWebhookSignature, webhookAllows } from "./index.ts";

interface WebhookGolden {
  webhook_allow: { name: string; body: string; allowed: boolean }[];
  webhook_timestamps: {
    secret: string;
    body: string;
    now: number;
    cases: { timestamp: string; signature: string; verifies: boolean }[];
  };
  webhook_browser_role: {
    now: number;
    cases: { name: string; secret: string | null; body: string; headers: Record<string, string>; status: number }[];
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

describe("the signature on an answer that names a browser's role", () => {
  // At the library: no provider in this port asks a webhook for a role, so what
  // is held is which answers could be believed.
  const { now: at, cases } = golden.webhook_browser_role;

  it("replays every row", () => expect(cases).toHaveLength(10));

  it("is believed only when it is fresh and over these very bytes", () => {
    const believed = cases
      .filter(({ secret, body, headers }) =>
        verifyWebhookSignature(
          secret ?? undefined,
          new TextEncoder().encode(body),
          headers["X-Uterm-Signature"],
          headers["X-Uterm-Timestamp"],
          { now: at },
        ),
      )
      .map(({ name }) => name);
    expect(believed).toEqual([
      "signed admin",
      "signed operator",
      "signed, an unknown role",
      "signed, no role",
      "signed, but not a 200",
    ]);
  });
});

describe("the signature on an answer that says who a caller is", () => {
  // At the library: the server refuses an identity provider of its operator's,
  // so nothing here remembers which answers have let somebody in. What is held
  // is which are signed at all, an answer used before among them.
  const { secret, idp_replay: rows } = loadGolden<{
    secret: string;
    idp_replay: {
      name: string;
      steps: {
        at: number;
        body: string;
        signature: string | null;
        timestamp: string | null;
        subject: string | null;
      }[];
    }[];
  }>("webhookanswers_golden.json");

  it("has every row", () => expect(rows).toHaveLength(10));

  it.each(rows)("$name", ({ name, steps }) => {
    const again = name.startsWith("answered again") || name.endsWith("a clock that is ahead");
    for (const { at, body, signature, timestamp, subject } of steps) {
      const signed = verifyWebhookSignature(
        secret,
        new TextEncoder().encode(body),
        signature ?? undefined,
        timestamp ?? undefined,
        { now: at },
      );
      // 300 s is as old as an answer may be, and as far ahead.
      const fresh = Math.abs(at - Number(timestamp)) <= 300;
      expect(signed).toBe(subject !== null || (again && fresh));
    }
  });
});

describe("an answer of a policy webhook", () => {
  const BODY = Buffer.from('{"allow":true}');
  const NOW = 1_700_000_000;
  const headers = { "x-uterm-signature": buildWebhookSignature("s", BODY, `${NOW}`), "x-uterm-timestamp": `${NOW}` };

  it.each([undefined, null, "", " \t"])("is believed as it is without a secret: %j", (secret) => {
    expect(responseSignatureOk(secret, BODY, {}, NOW)).toBe(true);
  });

  it("is believed only with a signature of now when there is one", () => {
    expect(responseSignatureOk("s", BODY, headers, NOW)).toBe(true);
    expect(responseSignatureOk("s", BODY, headers, NOW + 301)).toBe(false);
    expect(responseSignatureOk("other", BODY, headers, NOW)).toBe(false);
    expect(responseSignatureOk("s", BODY, {}, NOW)).toBe(false);
  });
});
