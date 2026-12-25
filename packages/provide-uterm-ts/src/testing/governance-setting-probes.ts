//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server does with and without each setting of `[governance]` that names a service to be asked or told. */

import type { BootstrappedServer } from "../server/bootstrap.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { ask } from "./served.ts";
import { type FakeSocket, joinBrowser, settled } from "./socket-harness.ts";

type Document = Record<string, unknown>;

/** What both ends sign with. */
const SHARED = "a-secret-of-both-ends"; // pragma: allowlist secret

/** What was asked, oldest first. */
const questions: Document[] = [];

/** What a service of the operator answers to `question` at `path`: yes, to whatever it is asked. */
export function governanceAnswer(path: string, question: string): { headers: Record<string, string>; body: string } {
  questions.push(JSON.parse(question));
  const body = JSON.stringify({ allow: true, action: "allow" });
  const timestamp = String(Date.now() / 1000);
  const signature = buildWebhookSignature(SHARED, Buffer.from(body), timestamp);
  return {
    headers: path.includes("/signed") ? { "X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature } : {},
    body,
  };
}

const governance = (settings: Document): Document => ({ governance: settings });

/** The status of what only an admin may ask for, and `token`'s holder is one. */
const listed = async (server: BootstrappedServer): Promise<number> =>
  (await ask(server, "GET", "/api/approvals", undefined, { Authorization: `Bearer ${server.token}` })).status;

/** The questions about how somebody types. */
const audits = () => questions.filter(({ heuristics }) => heuristics !== undefined);

/** Run the server with one worker and one browser until `done` says something. */
const running =
  <T>(done: (browser: FakeSocket) => T | undefined) =>
  async (server: BootstrappedServer): Promise<T | "nothing"> => {
    questions.length = 0;
    const stop = await server.app.start();
    const browser = await joinBrowser(server.hub);
    const until = performance.now() + 1500;
    let found = done(browser);
    while (found === undefined && performance.now() < until) {
      await settled();
      found = done(browser);
    }
    await browser.leave();
    await stop();
    return found === undefined ? "nothing" : found;
  };

/** Whether the browser was sent away, once somebody was asked. */
const sentAway = running((browser) => (audits().length > 0 && browser.closed ? "sent away" : undefined));
const threshold = (name: string) => running(() => (audits()[0]?.thresholds as Document | undefined)?.[name]);
const audited = running(() => (audits().length > 0 ? "asked" : undefined));

/**
 * The probes.
 *
 * @param engine Where the services are, each under `/governance`.
 */
export function governanceProbes(engine: () => string): Record<string, () => AuthProbe> {
  const at = (path: string) => `${engine()}/governance${path}`;
  const audit = { behavioral_audit_interval_s: 1 };
  return {
    "governance.authz_webhook_url": () => ({
      set: governance({ authz_webhook_url: `${engine()}/idp` }),
      ask: listed,
      answers: [200, 403],
    }),
    "governance.authz_webhook_secret": () => ({
      given: governance({ authz_webhook_url: at("/signed"), authz_webhook_secret: SHARED }),
      set: governance({ authz_webhook_secret: `${SHARED}-2` }),
      ask: listed,
      answers: [200, 403],
    }),
    "governance.authz_webhook_timeout_s": () => ({
      given: governance({ authz_webhook_url: at("/slow") }),
      set: governance({ authz_webhook_timeout_s: 0.05 }),
      ask: listed,
      answers: [200, 403],
    }),
    "governance.behavioral_audit_url": () => ({
      given: governance({ behavioral_audit_interval_s: 1 }),
      set: governance({ behavioral_audit_url: at("") }),
      ask: audited,
      answers: ["nothing", "asked"],
    }),
    "governance.behavioral_audit_secret": () => ({
      given: governance({ ...audit, behavioral_audit_url: at("/signed"), behavioral_audit_secret: SHARED }),
      set: governance({ behavioral_audit_secret: `${SHARED}-2` }),
      ask: sentAway,
      answers: ["nothing", "sent away"],
    }),
    "governance.behavioral_audit_interval_s": () => ({
      given: governance({ behavioral_audit_url: at("") }),
      set: governance({ behavioral_audit_interval_s: 1 }),
      ask: audited,
      answers: ["nothing", "asked"],
    }),
    "governance.behavioral_max_cps": () => ({
      given: governance({ ...audit, behavioral_audit_url: at("") }),
      set: governance({ behavioral_max_cps: 12 }),
      ask: threshold("max_cps"),
      answers: [null, 12],
    }),
    "governance.behavioral_min_jitter": () => ({
      given: governance({ ...audit, behavioral_audit_url: at("") }),
      set: governance({ behavioral_min_jitter: 0.5 }),
      ask: threshold("min_jitter"),
      answers: [null, 0.5],
    }),
    "governance.behavioral_fail_open": () => ({
      given: governance({ ...audit, behavioral_audit_url: `${engine()}/idp/down` }),
      set: governance({ behavioral_fail_open: true }),
      ask: running((browser) => (browser.closed ? "sent away" : undefined)),
      answers: ["sent away", "nothing"],
    }),
  };
}
