//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server does with and without each setting of `[governance]` that names a service to be asked or told. */

import type { IncomingHttpHeaders } from "node:http";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import type { AuthProbe } from "./auth-setting-probes.ts";
import { ask } from "./served.ts";
import { type FakeSocket, joinBrowser, settled } from "./socket-harness.ts";

type Document = Record<string, unknown>;

/** What both ends sign with. */
const SHARED = "a-secret-of-both-ends"; // pragma: allowlist secret

/** What was asked, oldest first. A server that has ended can still have asked the last of it. */
const questions: Document[] = [];

/** What a service of the operator answers to `question` at `path`: yes, to whatever it is asked. */
export function governanceAnswer(
  path: string,
  question: string,
  headers: IncomingHttpHeaders,
): { headers: Record<string, string>; body: string } {
  questions.push({
    ...JSON.parse(question),
    path,
    signed: "x-uterm-signature" in headers,
    authorization: headers.authorization,
  });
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
    const until = performance.now() + 3000;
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

/** What was asked at an address that one probe alone has. */
const askedAt = (address: string) => questions.filter(({ path }) => String(path).endsWith(address));

/** What the registry was told. */
const announcements = () => questions.filter(({ worker_count }) => worker_count !== undefined);
const announced = (read: (announcement: Document) => unknown) => running(() => announcements().map(read)[0]);

/** What the service was told of a browser that came and went. */
const told =
  <T>(read: (event: Document | undefined) => T) =>
  async (server: BootstrappedServer): Promise<T> => {
    questions.length = 0;
    const stop = await server.app.start();
    await (await joinBrowser(server.hub)).leave();
    await stop();
    return read(questions.find(({ event_type }) => event_type === "session.disconnected"));
  };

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
      given: governance({ behavioral_audit_url: at("/audit-interval") }),
      set: governance({ behavioral_audit_interval_s: 1 }),
      ask: running(() => (askedAt("/audit-interval").length > 0 ? "asked" : undefined)),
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
    "governance.registry_webhook_url": () => ({
      set: governance({ registry_webhook_url: at("/registry") }),
      ask: announced(({ node_id }) => node_id),
      answers: ["nothing", "default"],
    }),
    "governance.registry_webhook_secret": () => ({
      given: governance({ registry_webhook_url: at("/registry") }),
      set: governance({ registry_webhook_secret: SHARED }),
      ask: announced(({ authorization = "none" }) => authorization),
      answers: ["none", `Bearer ${SHARED}`],
    }),
    "governance.registry_webhook_interval_s": () => ({
      given: governance({ registry_webhook_url: at("/registry-interval") }),
      set: governance({ registry_webhook_interval_s: 0.01 }),
      ask: running(() => (askedAt("/registry-interval").length > 1 ? "again" : undefined)),
      answers: ["nothing", "again"],
    }),
    "governance.discovery_provider": () => ({
      given: governance({ registry_webhook_url: at("/registry") }),
      set: governance({ discovery_provider: "none" }),
      ask: announced(() => "told"),
      answers: ["told", "nothing"],
    }),
    "server.node_id": () => ({
      given: governance({ registry_webhook_url: at("/registry") }),
      set: { server: { node_id: "edge-7" } },
      ask: announced(({ node_id }) => node_id),
      answers: ["default", "edge-7"],
    }),
    "governance.telemetry_webhook_url": () => ({
      set: governance({ telemetry_webhook_url: at("") }),
      ask: told((event) => (event === undefined ? "nothing" : "told")),
      answers: ["nothing", "told"],
    }),
    "governance.telemetry_webhook_secret": () => ({
      given: governance({ telemetry_webhook_url: at("") }),
      set: governance({ telemetry_webhook_secret: SHARED }),
      ask: told((event) => event?.signed),
      answers: [false, true],
    }),
    "governance.telemetry_webhook_timeout_s": () => ({
      given: governance({ telemetry_webhook_url: at("/slow") }),
      set: governance({ telemetry_webhook_timeout_s: 0.05 }),
      // The first event is given up on, and the second has just been sent when the server has ended.
      ask: async (server) => {
        const before = performance.now();
        await told(() => "ended")(server);
        return performance.now() - before > 240 ? "waits" : "gives up";
      },
      answers: ["waits", "gives up"],
    }),
  };
}
