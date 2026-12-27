//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who a caller is, by asking an external service. */

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { buildWebhookSignature, verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { type Answer, type Arrived, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, NOW, serve } from "../testing/served.ts";
import { AuditLog } from "./audit-log.ts";
import { ReplayCache, WebhookIdentity, type WebhookIdentityOptions } from "./webhook-identity.ts";

interface Step {
  at: number;
  body: string;
  signature: string | null;
  timestamp: string | null;
  subject: string | null;
}

const {
  idp_replay: replays,
  idp_principal: principals,
  answer_limit: limits,
  secret: SECRET,
} = loadGolden<{
  idp_replay: { name: string; steps: Step[] }[];
  idp_principal: { answer: unknown; principal: Record<string, unknown> | null }[];
  answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
  secret: string;
}>("webhookanswers_golden.json");

const wire = new OutboundWire(["idp.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const OUTBOUND = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };

/** What asks the service, and what it wrote down. */
function asking(more: Partial<WebhookIdentityOptions> = {}) {
  const log = recording();
  const audit = new AuditLog(log.logger);
  const recorded = vi.spyOn(audit, "record");
  const identity = new WebhookIdentity({
    ...OUTBOUND,
    url: "https://idp.example/who?key=hunter2",
    secret: SECRET,
    timeoutS: 5,
    now: () => NOW,
    forwardHeaders: new Set(["authorization"]),
    forwardCookies: new Set(["token"]),
    requireSignedResponse: true,
    requireResponseNonce: false,
    audit,
    logger: log.logger,
    ...more,
  });
  const from = (headers: Record<string, string> = {}) => identity.principal({ headers: new Headers(headers) });
  const failures = () => recorded.mock.calls.map(([{ action, detail }]) => [action, detail]);
  return { from, failures, log };
}

/** Have the service answer `body`, signed at `at`. */
const signing =
  (body: string | ((question: { nonce: string }) => unknown), at = NOW): Answer =>
  ({ body: question }) => {
    const answer = typeof body === "string" ? body : JSON.stringify(body(JSON.parse(question)));
    const signature = buildWebhookSignature(SECRET, Buffer.from(answer), String(at));
    return { headers: { "X-Uterm-Timestamp": String(at), "X-Uterm-Signature": signature }, body: answer };
  };

const NOBODY = {
  subject_id: "anonymous",
  tenant_id: null,
  roles: ["viewer"],
  scopes: [],
  claims: {},
  display_name: null,
};
const refusedFor = (error: string) => [["auth.webhook_idp_failure", { url: "https://idp.example/who?***", error }]];

describe("what the service is asked", () => {
  it("is shown the credentials it is to judge, and nothing else of the request", async () => {
    wire.answer = signing('{"subject_id": "ada"}');
    await asking().from({ Authorization: "Bearer x", Cookie: "token=t; other=o", "X-Other": "o" });
    const [{ method, body, headers }] = wire.arrived as [Arrived];
    const question = JSON.parse(body);
    expect(method).toBe("POST");
    expect(question).toEqual({
      headers: { authorization: "Bearer x" },
      cookies: { token: "t" },
      action: "resolve_principal",
      nonce: expect.stringMatching(/^[\w-]{22}$/),
    });
    expect(headers).toMatchObject({ "content-type": "application/json", "x-uterm-nonce": question.nonce });
    const signature = [headers["x-uterm-signature"], headers["x-uterm-timestamp"]] as [string, string];
    expect(verifyWebhookSignature(SECRET, Buffer.from(body), ...signature, { now: NOW })).toBe(true);
  });

  it("is asked anew each time, and unsigned without a secret", async () => {
    wire.answer = () => ({ body: '{"subject_id": "ada"}' });
    const { from } = asking({ secret: null, requireSignedResponse: false });
    for (const _ of [1, 2]) {
      // Nothing an answer that nobody signed could be told apart by.
      expect((await from()).subject_id).toBe("ada");
    }
    const [one, two] = wire.arrived.map(({ body }) => JSON.parse(body));
    expect(one.nonce).not.toBe(two.nonce);
    expect([one.headers, one.cookies]).toEqual([{}, {}]);
    expect(wire.arrived[0]?.headers).not.toHaveProperty("x-uterm-signature");
  });

  it("is chosen by the configuration, whatever the mode", async () => {
    wire.answer = signing(() => ({ subject_id: "ada", roles: ["admin"] }));
    const auth = {
      ...JWT_AUTH,
      mode: "header",
      header_mode_acknowledged: true,
      role_cookie: "Role",
      identity_provider: "webhook",
      webhook_idp_url: "https://idp.example/who",
      webhook_idp_secret: SECRET,
      webhook_idp_forward_headers: ["X-Badge"],
      webhook_idp_forward_cookies: ["badge"],
    };
    const headers = {
      Authorization: "a",
      "X-Api-Key": "k",
      "X-Uterm-Principal": "mallory",
      "X-Uterm-Role": "r",
      "X-Uterm-Tenant": "t",
      "X-Badge": "b",
      Cookie: "uterm_token=1; uterm_principal=2; Role=3; badge=4; role=5; uterm_tenant=6",
    };
    const answer = await ask(serve([], { auth }, { outbound: OUTBOUND }), "GET", "/api/approvals", undefined, headers);
    expect(answer.status).toBe(200);
    expect(JSON.parse(wire.arrived[0]?.body as string)).toEqual({
      action: "resolve_principal",
      nonce: expect.any(String),
      headers: {
        authorization: "a",
        "x-api-key": "k",
        "x-uterm-principal": "mallory",
        "x-uterm-role": "r",
        "x-badge": "b",
      },
      cookies: { uterm_token: "1", uterm_principal: "2", Role: "3", badge: "4" },
    });
  });
});

describe("whose answer it is", () => {
  it("replays every timeline", () => expect(replays).toHaveLength(10));

  it.each(replays)("$name", async ({ steps }) => {
    let at = 0;
    const { from } = asking({ now: () => at });
    for (const step of steps) {
      at = step.at;
      const signed = { "X-Uterm-Signature": step.signature, "X-Uterm-Timestamp": step.timestamp };
      const headers = Object.fromEntries(Object.entries(signed).filter(([, value]) => value !== null));
      wire.answer = () => ({ body: step.body, headers: headers as Record<string, string> });
      expect((await from()).subject_id).toBe(step.subject ?? "anonymous");
    }
  });

  it("is nobody's when it is not signed, or was given before, and the log says so", async () => {
    const { from, failures } = asking();
    const answer = signing('{"subject_id": "ada"}');
    const unsigned: Answer = () => ({ body: '{"subject_id": "ada"}' });
    for (const [given, subject] of [
      [unsigned, "anonymous"],
      [answer, "ada"],
      [answer, "anonymous"],
    ] as const) {
      wire.answer = given;
      expect((await from()).subject_id).toBe(subject);
    }
    expect(failures()).toEqual([
      ...refusedFor("webhook IdP response signature verification failed"),
      ...refusedFor("webhook IdP response replay detected"),
    ]);
  });

  const rows = limits.filter(({ webhook }) => webhook === "identity_provider");
  it.each(rows)("may be $padded_to bytes long: $taken", async ({ body, padded_to, taken }) => {
    wire.answer = signing(body.padEnd(padded_to));
    expect((await asking().from()).subject_id).toBe(taken ? "alice" : "anonymous");
  });

  it("is that of this question, when it says so and when it has to", async () => {
    const said = (nonce: (question: { nonce: string }) => unknown) =>
      signing((question) => ({ subject_id: "ada", nonce: nonce(question) }));
    for (const [answer, freely, strictly] of [
      [said(({ nonce }) => nonce), true, true],
      [said(() => undefined), true, false],
      [said(() => null), true, false],
      [said(() => "another"), false, false],
      [said(() => ""), false, false],
      [said(() => 5), false, false],
    ] as const) {
      wire.answer = answer;
      const taken = [false, true].map(async (requireResponseNonce) => {
        const { from, failures } = asking({ requireResponseNonce });
        const known = (await from()).subject_id === "ada";
        expect(failures()).toEqual(known ? [] : refusedFor("webhook IdP response nonce missing or mismatched"));
        return known;
      });
      expect(await Promise.all(taken)).toEqual([freely, strictly]);
    }
  });
});

describe("what an answer makes of a caller", () => {
  it("is what it says, with no role this server does not know", async () => {
    wire.answer = signing(() => ({
      subject_id: "ada",
      roles: ["operator", "superuser"],
      scopes: ["session.read"],
      claims: { team: "a" },
      display_name: "Ada",
    }));
    expect(await asking().from()).toEqual({
      subject_id: "ada",
      tenant_id: null,
      roles: new Set(["operator"]),
      scopes: new Set(["session.read"]),
      claims: { team: "a" },
      admin_session_scope: null,
    });
    wire.answer = signing(() => ({ subject_id: "ada" }));
    expect(await asking().from()).toMatchObject({ roles: new Set(["viewer"]), scopes: new Set(), claims: {} });
  });

  it.each(principals)("is what the reference takes $answer for", async ({ answer, principal }) => {
    wire.answer = signing(() => answer);
    const who = await asking().from();
    // Nothing here shows a display name, which has to be one all the same.
    const { display_name: _, ...caller } = principal ?? NOBODY;
    expect({ ...who, roles: [...who.roles].sort(), scopes: [...who.scopes].sort() }).toEqual({
      ...caller,
      admin_session_scope: null,
    });
  });

  it.each([
    ["[]", "webhook IdP response is not a JSON object"],
    ["null", "webhook IdP response is not a JSON object"],
    ['"ada"', "webhook IdP response is not a JSON object"],
    ["{}", "webhook IdP response missing subject_id"],
    ['{"subject_id": " "}', "webhook IdP response missing subject_id"],
    ['{"subject_id": 5}', "webhook IdP response missing subject_id"],
    ['{"subject_id": "ada", "roles": null}', "webhook IdP response roles must be a list of strings"],
    ['{"subject_id": "ada", "roles": "admin"}', "webhook IdP response roles must be a list of strings"],
    ['{"subject_id": "ada", "roles": ["admin", 5]}', "webhook IdP response roles must be a list of strings"],
    ['{"subject_id": "ada", "display_name": 5}', "webhook IdP response display_name must be a string"],
    ['{"subject_id": "ada", "scopes": "all"}', "webhook IdP response scopes must be a list of strings"],
    ['{"subject_id": "ada", "scopes": ["a", 5]}', "webhook IdP response scopes must be a list of strings"],
    ['{"subject_id": "ada", "claims": []}', "webhook IdP response claims must be an object"],
    ["who?", expect.stringContaining("is not valid JSON")],
  ])("%s makes nobody of him", async (body, error) => {
    wire.answer = signing(body);
    const { from, failures, log } = asking();
    expect((await from()).subject_id).toBe("anonymous");
    expect(failures()).toEqual(refusedFor(error));
    expect(log.events("audit_event")[0]?.detail).toEqual({ url: "https://idp.example/who?***" });
    expect(log.events("webhook_auth_failed")).toEqual([
      { url: "https://idp.example/who?***", error: expect.stringMatching(/^(SyntaxError|Error)$/) },
    ]);
  });

  it("makes nobody of him when it is no text", async () => {
    const body = Buffer.from('{"subject_id": "ada\xff"}', "latin1");
    wire.answer = () => ({ body });
    const { from, failures } = asking({ requireSignedResponse: false });
    expect((await from()).subject_id).toBe("anonymous");
    expect(failures()).toEqual(refusedFor("The encoded data was not valid for encoding utf-8"));
  });

  it("is nobody when there is none", async () => {
    for (const status of [300, 401, 503]) {
      wire.answer = (arrived) => ({ ...signing('{"subject_id": "ada"}')(arrived), status });
      const { from, failures } = asking();
      expect((await from()).subject_id).toBe("anonymous");
      expect(failures()).toEqual(refusedFor(`HTTP ${status}`));
    }
    wire.answer = (arrived) => ({ ...signing('{"subject_id": "ada"}')(arrived), status: 299 });
    expect((await asking().from()).subject_id).toBe("ada");
    clearEgressCache();
    const { from, failures } = asking({ resolve: async () => [] });
    expect((await from()).subject_id).toBe("anonymous");
    expect(JSON.stringify(failures())).toContain("could not be resolved");
    expect(JSON.stringify(failures())).not.toContain("hunter2");
  });
});

describe("the answers that were given before", () => {
  it("are forgotten when none of them can be good any more, and the oldest when there are too many", () => {
    const cache = new ReplayCache(2);
    expect(cache.seenOrRecord("a", 0)).toBe(false);
    expect(cache.seenOrRecord("a", 600)).toBe(true);
    expect(cache.seenOrRecord("b", 600)).toBe(false);
    expect(cache.seenOrRecord("a", 601)).toBe(false);
    expect(cache.seenOrRecord("b", 601)).toBe(true);
    // The third one, so "b" goes: it was there before "a" came back.
    expect(cache.seenOrRecord("c", 601)).toBe(false);
    expect(cache.seenOrRecord("a", 601)).toBe(true);
    expect(cache.seenOrRecord("b", 601)).toBe(false);
  });
});
