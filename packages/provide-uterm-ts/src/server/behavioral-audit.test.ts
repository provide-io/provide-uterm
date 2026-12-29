//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Browsers audited by how they type. */

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import type { WorkerTermState } from "../hub/index.ts";
import { verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { type Arrived, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { NOW, serve } from "../testing/served.ts";
import { type FakeSocket, joinBrowser, joinWorker, known, WORKER_TOKEN } from "../testing/socket-harness.ts";
import type { Stop } from "./feature.ts";
import { closeReason } from "./ws/connection.ts";

interface Answered {
  name: string;
  body: string;
  status: number;
  headers: Record<string, string>;
  secret: string | null;
  outcome: { behavioral: string; behavioral_fail_open: string };
}

const { now: SIGNED_AT, cases: ANSWERS } = loadGolden<{ governance_answers: { now: number; cases: Answered[] } }>(
  "security_identity_golden.json",
).governance_answers;
const LIMITS = loadGolden<{ answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[] }>(
  "webhookanswers_golden.json",
).answer_limit.filter(({ webhook }) => webhook === "behavioral_audit");
const DENIALS = loadGolden<{ denials: { reason: string | null; close: { code: number; reason: string } }[] }>(
  "router_behavioral_golden.json",
).denials;

const wire = new OutboundWire(["audit.example"]);
const OUTBOUND = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };
let stop: Stop | undefined;
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
});
afterEach(async () => {
  await stop?.();
  stop = undefined;
  vi.useRealTimers();
});

/** A server that audits, with one worker, in place of the one before. */
async function audited(settings: Record<string, unknown> = {}, now = NOW, outbound = OUTBOUND) {
  // Its audits would be counted among those of the new one.
  await stop?.();
  const log = recording();
  const governance = { behavioral_audit_url: "https://audit.example/typing?key=hunter2", ...settings };
  const auth = { worker_bearer_token: WORKER_TOKEN };
  const server = serve([], { governance, auth }, { outbound, logger: log.logger, now: () => now });
  stop = await server.app.start();
  const worker = await joinWorker(server.hub);
  return { ...server, log, worker };
}

const saying = (answer: unknown, more: object = {}) => {
  wire.answer = () => ({ body: JSON.stringify(answer), ...more });
};
/** Time for what was asked to get out, on a clock that is not the test's. */
const aMoment = () => new Promise((resolve) => setTimeout(resolve, 20));
const questions = () => wire.arrived.map(({ body }) => JSON.parse(body));

/** Audit until every one of `browsers` was sent away or asked about again, and say how each was closed. */
async function audit(seconds: number, ...browsers: FakeSocket[]) {
  const before = wire.arrived.length;
  vi.advanceTimersByTime(seconds * 1000);
  await vi.waitUntil(
    () => {
      vi.advanceTimersByTime(seconds * 1000);
      return browsers.every(({ closed }) => closed) || wire.arrived.length > before + browsers.length;
    },
    { interval: 1 },
  );
  return browsers.map(({ closed }) => closed);
}

describe("the audit of how browsers type", () => {
  it("asks about every browser, and tells what is known of its typing", async () => {
    saying({ action: "allow" });
    const secret = "shared-by-both"; // pragma: allowlist secret
    const { hub } = await audited({
      behavioral_max_cps: 40,
      behavioral_min_jitter: 0.001,
      behavioral_audit_secret: secret,
    });
    const ada = await joinBrowser(hub, { principal: known("ada", ["viewer", "admin"]) });
    const bob = await joinBrowser(hub, { principal: known("bob", ["viewer"]), role: "viewer" });
    vi.spyOn(hub.keystrokes, "heuristics").mockReturnValueOnce({ cps: 7.5, jitter: 0.25 });
    vi.advanceTimersByTime(29_999);
    await aMoment();
    expect(wire.arrived).toEqual([]);
    vi.advanceTimersByTime(1);
    await vi.waitUntil(() => wire.arrived.length === 2, { interval: 1 });
    const thresholds = { max_cps: 40, min_jitter: 0.001 };
    expect(questions()).toEqual([
      {
        worker_id: "w1",
        client_id: "ada",
        tenant_id: null,
        session_tenant_id: null,
        heuristics: { cps: 7.5, jitter: 0.25, timestamp: NOW },
        thresholds,
        metadata: { principal: { subject_id: "ada", roles: ["admin", "viewer"] } },
      },
      {
        worker_id: "w1",
        client_id: "bob",
        tenant_id: null,
        session_tenant_id: null,
        heuristics: { cps: 0, jitter: 0, timestamp: NOW },
        thresholds,
        metadata: { principal: { subject_id: "bob", roles: ["viewer"] } },
      },
    ]);
    const { body, headers } = wire.arrived[0] as Arrived;
    const signed = [headers["x-uterm-signature"], headers["x-uterm-timestamp"]] as [string, string];
    expect(verifyWebhookSignature(secret, Buffer.from(body), ...signed, { now: NOW })).toBe(true);
    await ada.leave();
    await bob.leave();
  });

  it("counts what reaches the worker, and forgets who left", async () => {
    const { hub } = await audited();
    (hub.registry.get("w1") as WorkerTermState).inputMode = "open";
    const typing = await joinBrowser(hub);
    await typing.say({ type: "input", data: "a" });
    await typing.say({ type: "input", data: "b" });
    const [peer] = hub.keystrokes.tracked();
    expect(hub.keystrokes.heuristics(peer as object).cps).toBeGreaterThan(0);
    await typing.leave();
    expect(hub.keystrokes.tracked()).toEqual([]);
    const watching = await joinBrowser(hub, { role: "viewer" });
    await watching.say({ type: "input", data: "a" });
    expect(hub.keystrokes.tracked()).toEqual([]);
  });

  it.each(DENIALS)("closes a denied browser: $close.reason", async ({ reason, close }) => {
    saying({ action: "deny", reason });
    const { hub, log } = await audited({ behavioral_audit_interval_s: 5 });
    const [closed] = await audit(5, await joinBrowser(hub));
    expect({ code: closed?.code, reason: closeReason(closed?.reason as string) }).toEqual(close);
    expect(log.events("behavioral_audit_denied")).toEqual([{ worker_id: "w1" }]);
  });

  it.each(ANSWERS)("goes by an answer: $name", async ({ body, status, headers, secret, outcome }) => {
    wire.answer = () => ({ body, status, headers });
    for (const [open, expected] of Object.entries({ false: outcome.behavioral, true: outcome.behavioral_fail_open })) {
      const settings = { behavioral_fail_open: open === "true", behavioral_audit_secret: secret };
      const { hub } = await audited(settings, SIGNED_AT);
      const [closed] = await audit(30, await joinBrowser(hub));
      expect(closed).toEqual(expected === "allow" ? undefined : { code: 1008, reason: "Behavioral anomaly" });
    }
  });

  it.each(LIMITS)("reads an answer of $padded_to bytes: $taken", async ({ body, padded_to, taken }) => {
    wire.answer = () => ({ body: body.padEnd(padded_to) });
    const { hub } = await audited();
    const [closed] = await audit(30, await joinBrowser(hub));
    expect(closed === undefined).toBe(taken);
  });

  it.each([
    ["the short form", { allow: true }],
    ["another action", { action: "wave" }],
    ["a reason that is no text", { action: "deny", reason: 7 }],
    ["no object", ["allow"], "the answer is not a JSON object"],
  ])("takes %s for no answer", async (_name, answer, error = "the answer holds no decision") => {
    saying(answer);
    for (const open of [false, true]) {
      const { hub, log } = await audited({ behavioral_fail_open: open });
      const [closed] = await audit(30, await joinBrowser(hub));
      expect(closed === undefined).toBe(open);
      expect(log.events("behavioral_audit_webhook_failed")[0]).toEqual({ worker_id: "w1", error: "Error" });
      expect(JSON.stringify(log.lines)).not.toContain(error);
      expect(JSON.stringify(log.lines)).not.toContain("hunter2");
    }
  });

  it("lets a browser stay whose input is only held", async () => {
    saying({ action: "hold" });
    const { hub, log } = await audited();
    expect(await audit(30, await joinBrowser(hub))).toEqual([undefined]);
    expect(log.events("background_service_failed")).toEqual([]);
  });

  it("asks once a second at most", async () => {
    saying({ action: "allow" });
    const resolve = vi.fn(OUTBOUND.resolve);
    const { hub } = await audited({ behavioral_audit_interval_s: 0.01 }, NOW, { ...OUTBOUND, resolve });
    const browser = await joinBrowser(hub);
    vi.advanceTimersByTime(999);
    await aMoment();
    expect(resolve).not.toHaveBeenCalled();
    expect(await audit(1, browser)).toEqual([undefined]);
  });

  it("does not hold up a server that ends, nor close anybody then", async () => {
    let arrived = () => {};
    const asked = new Promise<void>((resolve) => {
      arrived = resolve;
    });
    // No answer comes.
    const hanging = vi.fn(() => {
      arrived();
      return new Promise<string[]>(() => {});
    });
    const { hub } = await audited({}, NOW, { ...OUTBOUND, resolve: hanging });
    const browsers = [await joinBrowser(hub), await joinBrowser(hub)];
    vi.advanceTimersByTime(30_000);
    await asked;
    const before = performance.now();
    await stop?.();
    expect(performance.now() - before).toBeLessThan(1000);
    expect(browsers.map(({ closed }) => closed)).toEqual([undefined, undefined]);
    expect(hanging).toHaveBeenCalledTimes(1);
  });

  it("asks nobody unless somebody is named", async () => {
    const { hub, log } = await audited({ behavioral_audit_url: null, behavioral_audit_interval_s: 1 });
    await joinBrowser(hub);
    vi.advanceTimersByTime(10_000);
    await aMoment();
    expect(wire.dialled).toEqual([]);
    expect(log.events("behavioral_audit_webhook_failed")).toEqual([]);
  });

  it("says what failed in a server that is at fault", async () => {
    const { hub, log } = await audited();
    const error = new Error("broken");
    vi.spyOn(hub.registry, "items").mockImplementationOnce(() => {
      throw error;
    });
    vi.advanceTimersByTime(30_000);
    await aMoment();
    expect(log.events("background_service_failed")).toEqual([{ error: "Error", background_task: "behavioral_audit" }]);
  });
});
