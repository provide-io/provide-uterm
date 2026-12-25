//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A resolver that never answers holds nobody up for longer than recorded. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  assertConnectorTargetAllowed,
  assertWebhookTargetAllowed,
  clearEgressCache,
  EGRESS_RESOLVE_TIMEOUT_S,
  EgressBlockedError,
  validateWebhookUrl,
  WEBHOOK_DELIVERY_DNS_TIMEOUT_S,
  WEBHOOK_DNS_TIMEOUT_S,
  WebhookUrlError,
  webhookDeliveryAddresses,
} from "./index.ts";

const { webhook_dns_timeouts: recorded } = loadGolden<{
  webhook_dns_timeouts: { delivery_s: number; operator_guard_s: number; registration_s: number };
}>("security_connectors_golden.json");

const URL = "https://hook.example/in";
const resolve = () => new Promise<string[]>(() => {});

const GUARDS: [string, number, () => Promise<unknown>, unknown][] = [
  [
    "the operator's webhooks",
    recorded.operator_guard_s,
    () => assertWebhookTargetAllowed(URL, { resolve }),
    new EgressBlockedError(`webhook target '${URL}' could not be resolved`),
  ],
  [
    // The reference gives both of its guards the one deadline.
    "a connector",
    recorded.operator_guard_s,
    () => assertConnectorTargetAllowed("hook.example", { blockPrivate: false, resolve }),
    new EgressBlockedError("could not resolve connector host 'hook.example'"),
  ],
  [
    "a registration",
    recorded.registration_s,
    () => validateWebhookUrl(URL, { resolve }),
    new WebhookUrlError("webhook url host could not be resolved"),
  ],
  ["a delivery", recorded.delivery_s, () => webhookDeliveryAddresses(URL, { resolve }), []],
];

beforeEach(() => {
  vi.useFakeTimers();
  clearEgressCache();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("a resolver that never answers", () => {
  it("is waited for as long as the reference waits", () => {
    expect({
      delivery_s: WEBHOOK_DELIVERY_DNS_TIMEOUT_S,
      operator_guard_s: EGRESS_RESOLVE_TIMEOUT_S,
      registration_s: WEBHOOK_DNS_TIMEOUT_S,
    }).toEqual(recorded);
  });

  it.each(GUARDS)("is given up on for %s after %d s", async (_who, seconds, guard, outcome) => {
    const settled = vi.fn();
    void guard().then(settled, settled);
    await vi.advanceTimersByTimeAsync(seconds * 1000 - 1);
    expect(settled).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(settled).toHaveBeenCalledExactlyOnceWith(outcome);
  });

  it("leaves no timer behind once it has answered", async () => {
    const answered = { resolve: async () => ["93.184.216.34"] };
    await assertWebhookTargetAllowed(URL, answered);
    await assertConnectorTargetAllowed("hook.example", { blockPrivate: false, ...answered });
    await webhookDeliveryAddresses(URL, answered);
    expect(vi.getTimerCount()).toBe(0);
  });
});
