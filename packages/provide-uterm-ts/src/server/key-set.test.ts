//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The keys an issuer publishes: when they are fetched, and which answers hold any. */

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { KeySet, type KeySetOptions } from "./key-set.ts";

interface Step {
  at: number;
  kid: string;
  /** The keys at the issuer, or nothing while it is down. */
  published: string[] | null;
  fetched: boolean;
  found: boolean;
}

interface Fetch {
  name: string;
  status: number;
  headers: Record<string, string>;
  body: string;
  padded_to: number;
  key: string | null;
  requests: string[];
}

const { jwks_cache: timelines, jwks_fetch: fetches } = loadGolden<{
  jwks_cache: { name: string; steps: Step[] }[];
  jwks_fetch: { url: string; resolved: string[]; cases: Fetch[] };
}>("security_identity_golden.json");

const wire = new OutboundWire(["idp.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const keySet = (more: Partial<KeySetOptions> = {}) =>
  new KeySet({
    url: fetches.url,
    resolve: async () => fetches.resolved,
    dial: wire.dialler(true),
    ca: wire.ca,
    ...more,
  });

const published = (names: readonly string[]) =>
  JSON.stringify({ keys: names.map((kid) => ({ kty: "oct", k: "c2lnbmVkLXdpdGgtdGhpcw", kid })) });

/** Whether there is a key called `kid`. */
const has = (keys: KeySet, kid: string) =>
  keys.key(kid).then(
    ({ id }) => id === kid,
    () => false,
  );

describe("when the keys are fetched", () => {
  it("replays every timeline", () => expect(timelines).toHaveLength(6));

  it.each(timelines)("$name", async ({ steps }) => {
    let at = 0;
    const keys = keySet({ mono: () => at });
    const seen: Step[] = [];
    for (const step of steps) {
      at = step.at;
      const before = wire.arrived.length;
      wire.answer = () => (step.published === null ? { status: 503 } : { body: published(step.published) });
      const found = await has(keys, step.kid);
      seen.push({ ...step, found, fetched: wire.arrived.length > before });
    }
    expect(seen).toEqual(steps);
  });

  it("is once for everybody who waits, and holds up nobody whose key is known", async () => {
    let at = 0;
    const keys = keySet({ mono: () => at });
    wire.answer = () => ({ body: published(["k1"]) });
    expect(await Promise.all(["k1", "k1", "x1"].map((kid) => has(keys, kid)))).toEqual([true, true, false]);
    expect(wire.arrived).toHaveLength(1);

    at = 40;
    const order: string[] = [];
    wire.answer = () => ({ body: published(["k1", "k2"]) });
    await Promise.all(["k2", "k1"].map(async (kid) => (await has(keys, kid)) && order.push(kid)));
    expect(order).toEqual(["k1", "k2"]);
    expect(wire.arrived).toHaveLength(2);
  });

  it("is again for a key that is not there, as soon as thirty seconds have gone by", async () => {
    let at = 0;
    const keys = keySet({ mono: () => at });
    wire.answer = () => ({ body: published(["k1"]) });
    for (const [seconds, fetches] of [
      [0, 1],
      [29.9, 1],
      [30, 2],
    ] as const) {
      at = seconds;
      expect(await has(keys, "k2")).toBe(false);
      expect(wire.arrived).toHaveLength(fetches);
    }
  });

  it("is not for a token that names no key", async () => {
    for (const kid of [undefined, ""]) {
      await expect(keySet().key(kid)).rejects.toThrow("Unable to find a signing key that matches: ");
    }
    expect(wire.arrived).toEqual([]);
  });
});

describe("what a fetch brings", () => {
  it("replays every case", () => expect(fetches.cases).toHaveLength(15));

  it.each(fetches.cases)("$name", async ({ status, headers, body, padded_to, key, requests }) => {
    wire.answer = () => ({ status, headers, body: body.padEnd(padded_to) });
    expect(await has(keySet(), "k1")).toBe(key === "k1");
    expect(wire.arrived.map(({ method, target, headers: { host } }) => `${method} https://${host}${target}`)).toEqual(
      requests,
    );
    expect(wire.dialled.map(({ address }) => address)).toEqual(fetches.resolved);
  });

  it("is the first of two keys of one name, and no more keys than anybody has", async () => {
    wire.answer = () => ({ body: published(Array.from({ length: 257 }, (_, index) => `k${index}`)) });
    const keys = keySet();
    expect(await has(keys, "k255")).toBe(true);
    expect(await has(keys, "k256")).toBe(false);
  });

  it("is what can be used of it, beside what cannot", async () => {
    const good = JSON.parse(published(["k1"])).keys[0];
    wire.answer = () => ({ body: JSON.stringify({ keys: [{ kty: "none", kid: "k0" }, good] }) });
    expect(await has(keySet(), "k1")).toBe(true);
  });

  it.each([
    ["null", "the answer holds no usable key"],
    ["{}", "the answer holds no usable key"],
    ['{"keys": "k1"}', "the answer holds no usable key"],
    ['{"keys": [{"kty": "none", "kid": "k1"}]}', "the answer holds no usable key"],
    [Buffer.from(published(["k1\xff"]), "latin1"), "The encoded data was not valid for encoding utf-8"],
  ])("may be nothing: %s", async (body, why) => {
    wire.answer = () => ({ body });
    await expect(keySet().key("k1")).rejects.toThrow(`the signing keys could not be fetched: ${why}`);
  });

  it("goes through the egress proxy", async () => {
    wire.proxyPort = 3128;
    wire.answer = () => ({ body: published(["k1"]) });
    const keys = keySet({ egressProxyUrl: "http://proxy.example:3128", resolve: async () => ["10.9.9.9"] });
    expect(await has(keys, "k1")).toBe(true);
    expect(wire.dialled).toEqual([{ address: "10.9.9.9", port: 3128 }]);
  });

  it("says why there is nothing, and not where", async () => {
    wire.answer = () => ({ status: 500 });
    const url = "https://user:hunter2@idp.example/jwks?key=hunter2"; // pragma: allowlist secret
    const keys = keySet({ url });
    await expect(keys.key("k1")).rejects.toThrow(/^the signing keys could not be fetched: HTTP 500$/);
    await expect(keys.key("k1")).rejects.toThrow(/^the signing keys could not be fetched a moment ago$/);

    const quoting = keySet({ url, dial: async () => Promise.reject(new Error("no way to user:hunter2@idp.example")) });
    await expect(quoting.key("k1")).rejects.toThrow(
      /^the signing keys could not be fetched: what went wrong quotes the URL$/,
    );
  });
});
