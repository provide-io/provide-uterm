//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { createPrivateKey, createPublicKey, type KeyObject } from "node:crypto";
import { describe, expect, it } from "vitest";
import { loadGatewayKey } from "../serverconfig/gateways.ts";
import { loadGolden, must } from "../testing/golden.ts";
import {
  carriesPass,
  type GatewayPass,
  isSafeOrigin,
  KEYS_PAGE,
  legibleFingerprints,
  MAX_PASS_AHEAD_S,
  MAX_PASS_CHARS,
  MAX_PASS_LIFETIME_S,
  MAX_PASS_SKEW_S,
  MAX_USED_PASSES,
  makePass,
  PASS_LIFETIME_S,
  PASS_SCHEME,
  type PassBearer,
  type PassDoor,
  type PassRefusal,
  PassRefusedError,
  PassVerifier,
  type PassVerifierOptions,
  passAudience,
  readClaims,
  readPass,
  UsedPasses,
} from "./index.ts";

interface ServerRow {
  audience: string;
  clock_skew_seconds: number;
  started_at: number;
  gateways: string[];
}

interface PassRow {
  name: string;
  authorization: string[];
  other_credentials: boolean;
  act: PassDoor;
  session_id: string | null;
  now: number;
  refused?: PassRefusal;
  proved?: boolean;
}

interface PassSaid {
  gateway: string;
  audience: string;
  issued_at: number;
  expires_at: number;
  pass_id: string;
  act: PassDoor;
  fingerprint: string;
  address: string;
  session_id: string | null;
}

const corpus = loadGolden<{
  limits: Record<string, number | string>;
  server: ServerRow;
  keys: Record<string, { private_pem: string; public_pem: string }>;
  passes: (PassRow & { server: Partial<ServerRow>; pass?: PassSaid })[];
  histories: { name: string; limit: number; steps: (PassRow & { allowed: boolean; remembered: number })[] }[];
  carries: { authorization: string[]; carries: boolean }[];
  audiences: { url: string; audience: string | null; safe: boolean }[];
  made: {
    act: PassDoor;
    session_id: string | null;
    now: number;
    header: Record<string, unknown>;
    claims: Record<string, unknown>;
  }[];
}>("gatewaypass_golden.json");

/** The key pair of the gateway `name`. */
function keysOf(name: string): { own: KeyObject; known: KeyObject } {
  const { private_pem, public_pem } = must(corpus.keys[name], name);
  return { own: createPrivateKey(private_pem), known: loadGatewayKey(public_pem) };
}

function verifierOf(row: Partial<ServerRow> = {}, more: Partial<PassVerifierOptions> = {}): PassVerifier {
  const server = { ...corpus.server, ...row };
  return new PassVerifier({
    gateways: new Map(server.gateways.map((name) => [name, keysOf(name).known])),
    audience: server.audience,
    clockSkewS: server.clock_skew_seconds,
    startedAt: server.started_at,
    allow: () => true,
    ...more,
  });
}

function bearerOf({ authorization, other_credentials, act, session_id, now }: PassRow): PassBearer {
  return { authorization, otherCredentials: other_credentials, door: act, sessionId: session_id, now };
}

/** What came of a pass, as a row of the corpus says it. */
function judged(verify: () => GatewayPass): Record<string, unknown> {
  try {
    const pass = verify();
    return {
      pass: {
        gateway: pass.gateway,
        audience: pass.audience,
        issued_at: pass.issuedAt,
        expires_at: pass.expiresAt,
        pass_id: pass.passId,
        act: pass.door,
        fingerprint: pass.fingerprint,
        address: pass.address,
        session_id: pass.sessionId,
      },
    };
  } catch (error) {
    if (!(error instanceof PassRefusedError)) {
      throw error;
    }
    return { refused: error.reason, proved: error.refused !== undefined };
  }
}

describe("a pass", () => {
  it.each(corpus.passes)("is judged alone: $name", (row) => {
    const { pass, refused, proved } = row;
    const wanted = pass === undefined ? { refused, proved } : { pass };
    expect(judged(() => verifierOf(row.server).verify(bearerOf(row)))).toEqual(wanted);
  });

  it.each(corpus.histories)("is judged after others: $name", ({ limit, steps }) => {
    const used = new UsedPasses(limit);
    let allowed = true;
    const asked: string[] = [];
    const allow = (gateway: string) => {
      asked.push(gateway);
      return allowed;
    };
    const verifier = verifierOf({}, { used, allow });
    for (const row of steps) {
      ({ allowed } = row);
      const { refused, proved } = judged(() => verifier.verify(bearerOf(row)));
      expect({ refused, proved, remembered: used.size }).toEqual({
        refused: row.refused,
        proved: row.proved,
        remembered: row.remembered,
      });
    }
    // Only one that is good otherwise counts towards the rate of its gateway.
    expect(asked.length).toBeGreaterThan(0);
    expect(asked).toHaveLength(
      steps.filter(({ refused }) => [undefined, "used", "full", "rate"].includes(refused)).length,
    );
  });

  it.each(corpus.carries)("is meant by $authorization: $carries", ({ authorization, carries }) => {
    expect(carriesPass(authorization)).toBe(carries);
  });

  it.each(corpus.made)("is made for the door $act", ({ act, session_id, now, header, claims }) => {
    const { own } = keysOf("office");
    const request = {
      gateway: "office",
      audience: corpus.server.audience,
      door: act,
      fingerprint: String(claims.fp),
      address: String(claims.ip),
      now,
      ...(session_id !== null && { sessionId: session_id }),
    };
    const authorization = makePass(own, request);
    const parts = authorization.slice(`${PASS_SCHEME} `.length).split(".");
    const [head, body] = parts.slice(0, 2).map((part) => JSON.parse(Buffer.from(part, "base64url").toString()));
    const { jti, ...said } = body;
    expect(head).toEqual(header);
    expect(said).toEqual(claims);
    const bearer = { authorization: [authorization], otherCredentials: false, door: act, sessionId: session_id, now };
    expect(verifierOf().verify(bearer).passId).toBe(jti);
    expect(makePass(own, request)).not.toContain(parts[1]);
  });

  it("is refused at once however long it is", () => {
    const authorization = [`${PASS_SCHEME} ${"a.".repeat(500_000)}`];
    const bearer = { authorization, otherCredentials: false, door: "key", sessionId: null, now: 0 } as const;
    expect(judged(() => verifierOf().verify(bearer))).toEqual({ refused: "malformed", proved: false });
  });

  it("goes by the numbers of the other ports", () => {
    expect({
      scheme: PASS_SCHEME,
      lifetime_s: PASS_LIFETIME_S,
      max_lifetime_s: MAX_PASS_LIFETIME_S,
      max_skew_s: MAX_PASS_SKEW_S,
      max_ahead_s: MAX_PASS_AHEAD_S,
      max_used: MAX_USED_PASSES,
      max_chars: MAX_PASS_CHARS,
    }).toEqual(corpus.limits);
    expect(KEYS_PAGE).toBe("/app/ssh-keys");
  });

  it("is not kept longer than it is good, in a table with the size of the default", () => {
    const used = new UsedPasses();
    for (const [id, until] of [
      ["a", 10],
      ["b", 10],
      ["c", 11],
    ] as const) {
      expect(used.use(id, until, 0)).toBeUndefined();
    }
    expect(used.use("d", 12, 10)).toBeUndefined();
    expect(used.size).toBe(2);
    expect(used.use("c", 12, 10)).toBe("used");
    // One that comes again is not let go of with the one before.
    expect(used.use("a", 20, 10)).toBeUndefined();
    expect(used.use("a", 20, 10)).toBe("used");
  });

  /** The parts of a pass whose claims are written like that. */
  const written = (claims: string | Buffer, header = "{}") => {
    const [first, second] = [header, claims].map((part) => Buffer.from(part).toString("base64url"));
    return () => readPass(`${PASS_SCHEME} ${first}.${second}.AAAA`);
  };

  it.each([
    ['{"a":1,"b":"a"}', { a: 1, b: "a" }],
    ['{"a":"b","b":1}', { a: "b", b: 1 }],
    ['{"a":{"b":1},"b":{"a":1,"b":1}}', { a: { b: 1 }, b: { a: 1, b: 1 } }],
    ['["a",{"a":"a"}]', undefined],
    ['{"a":{"b":1},"a":2}', undefined],
    ['{"b":{"a":1,"a":1}}', undefined],
    ['{"a":"\\ud800"}', undefined],
    ["null", undefined],
    ['"a"', undefined],
    ["7", undefined],
    ['\ufeff{"a":1}', undefined],
    [Buffer.from([0x7b, 0x22, 0xff, 0x22, 0x3a, 0x31, 0x7d]), undefined],
  ])("holds one object, each of whose names is there once: %s", (claims, said) => {
    if (said === undefined) {
      expect(written(claims)).toThrow(new PassRefusedError("malformed"));
    } else {
      expect(written(claims)().claims).toEqual(said);
    }
  });

  it.each([
    ["sid", undefined],
    ["jti", ["0".repeat(32)]],
    ["fp", [`SHA256:${"A".repeat(43)}`]],
    ["ip", ["192.0.2.1"]],
  ])("says no %s as %j", (name, value) => {
    const claims = {
      iss: "office",
      aud: "https://uterm.example.com",
      iat: 1,
      exp: 2,
      jti: "0".repeat(32),
      act: "open",
      fp: `SHA256:${"A".repeat(43)}`,
      ip: "192.0.2.1",
      sid: "s",
    };
    expect(readClaims(claims).sessionId).toBe("s");
    const { [name]: _said, ...others } = claims as Record<string, unknown>;
    const wrong = value === undefined ? { ...others, other: "s" } : { ...others, [name]: value };
    expect(() => readClaims(wrong)).toThrow(new PassRefusedError("claims"));
  });
});

describe("the origin of a server", () => {
  it.each(corpus.audiences)("of $url is $audience", ({ url, audience, safe }) => {
    if (audience === null) {
      expect(() => passAudience(url)).toThrow(/^(must be an http|holds a)/);
      return;
    }
    expect(passAudience(url)).toBe(audience);
    expect(isSafeOrigin(audience)).toBe(safe);
  });

  it("may have any port that there is", () => {
    expect(passAudience("http://uterm.example.com:1")).toBe("http://uterm.example.com:1");
    expect(passAudience("http://uterm.example.com:65535")).toBe("http://uterm.example.com:65535");
  });

  it("is safe on this machine and nowhere that only sounds like it", () => {
    expect(isSafeOrigin("http://localhost:1")).toBe(true);
    expect(isSafeOrigin("http://localhost.example.com")).toBe(false);
  });

  it.each([
    ["https://user:secret@uterm.example.com", "must be an http(s) URL without a user, a query or a fragment"], // pragma: allowlist secret
    ["https://[::1::2]", "holds an IPv6 address that is none"],
    ["https://uterm.example.com:65536", "holds a port that is none"],
    ["https://uterm.example.com:0", "holds a port that is none"],
  ])("%s says why it is none, and is not quoted", (url, why) => {
    expect(() => passAudience(url)).toThrow(new Error(why));
  });
});

it.each([
  ["", ""],
  ["%3A", "%2B%2f"],
  ["%3a", "%2b+"],
])("a log shows a part of each fingerprint, however it is spelt: %s", (colon, tail) => {
  const start = `SHA256${colon || ":"}${"aZ09+/%2f".repeat(4)}abcd`;
  const all = `${start}${"x".repeat(tail ? 9 : 11)}${tail}`;
  expect(legibleFingerprints(`of ${all}, of ${all}!`)).toBe(`of ${start}..., of ${start}...!`);
  expect(legibleFingerprints(`${all}x`)).toBe(`${all}x`);
  expect(legibleFingerprints(all.slice(0, -1))).toBe(all.slice(0, -1));
});

it("a key pair of the corpus is one", () => {
  const { own, known } = keysOf("office");
  expect(createPublicKey(own).equals(known)).toBe(true);
});
