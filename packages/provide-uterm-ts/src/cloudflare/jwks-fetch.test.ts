//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How the Worker fetches the keys its tokens are verified with, and how long it
 * believes them. The rows are the ones the server's own fetch is held to.
 */

import { createServer, type RequestListener } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { decodeJwt, defaultConfig, findJwk, JwksCache, type JwtConfig, requestJwks } from "./index.ts";
import { JWKS_CACHE_TTL_S, JWKS_NEGATIVE_TTL_S, JWKS_STALE_MAX_S } from "./jwt-verify.ts";

const { cases, limits } = loadGolden<{
  jwks_fetch: {
    cases: {
      name: string;
      status: number;
      headers: Record<string, string>;
      body: string;
      padded_to: number;
      key: string | null;
      requests: string[];
    }[];
    limits: { answer_bytes: number; failure_backoff_s: number; fetch_s: number; lifespan_s: number };
  };
}>("security_identity_golden.json").jwks_fetch;

const closing: (() => void)[] = [];

afterEach(() => {
  vi.restoreAllMocks();
  for (const close of closing.splice(0)) {
    close();
  }
});

/** An endpoint of the test's own, on a port of the system's choice. */
async function serve(listener: RequestListener): Promise<string> {
  const server = createServer(listener);
  closing.push(() => {
    server.closeAllConnections();
    server.close();
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return `http://127.0.0.1:${(server.address() as AddressInfo).port}/jwks`;
}

describe("the key set fetch", () => {
  it("checks how deep an answer nests before parsing it", async () => {
    let body = "";
    const url = await serve((_request, response) => void response.end(body));
    for (const depth of [65, 5000, 200_000]) {
      body = `{"keys":[],"n":${"[".repeat(depth - 1)}${"]".repeat(depth - 1)}}`;
      await expect(requestJwks(url)).rejects.toThrow("JWKS fetch failed: SyntaxError");
    }
    body = `{"keys":[],"n":${"[".repeat(63)}${"]".repeat(63)}}`;
    expect(await requestJwks(url)).toMatchObject({ keys: [] });
  });

  it("has every row", () => {
    expect(cases).toHaveLength(15);
  });

  it.each(cases)("$name", async (row) => {
    const asked: string[] = [];
    const url = await serve((request, response) => {
      asked.push(`${request.method} ${request.url}`);
      const headers = row.headers.Location === undefined ? {} : { Location: "/elsewhere" };
      response.writeHead(request.url === "/jwks" ? row.status : 200, headers);
      response.end(row.body.padEnd(row.padded_to));
    });
    const key = await requestJwks(url)
      .then((jwks) => findJwk(jwks, "k1", "RS256").kid)
      .catch(() => null);
    expect(key).toBe(row.key);
    expect(asked).toEqual(row.requests.map((line) => line.replace("https://idp.example", "")));
  });

  it.each(["[]", '["k1"]', "null", "7", '"keys"'])("refuses %s, which is no key set", async (body) => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(body));
    await expect(requestJwks("https://idp/jwks")).rejects.toThrow("JWKS fetch failed: the answer is no key set");
  });

  it("refuses an answer without a body", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(null));
    await expect(requestJwks("https://idp/jwks")).rejects.toThrow("JWKS fetch failed: SyntaxError");
  });

  it("stops reading once an answer is too long", async () => {
    let sent = 0;
    const long = new ReadableStream({
      pull(controller) {
        sent += 1;
        controller.enqueue(new Uint8Array(limits.answer_bytes / 4));
        if (sent === 40) {
          controller.close();
        }
      },
    });
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(long));
    await expect(requestJwks("https://idp/jwks")).rejects.toThrow("JWKS fetch failed: the answer is too long");
    expect(sent).toBeLessThan(8);
  });

  it.each([
    ["the answer never starts", false],
    ["the answer never ends", true],
  ])("gives up when %s", async (_name, starts) => {
    const waits: number[] = [];
    vi.spyOn(AbortSignal, "timeout").mockImplementation((ms) => {
      waits.push(ms);
      const abort = new AbortController();
      setTimeout(() => abort.abort(new DOMException("late", "TimeoutError")), 50);
      return abort.signal;
    });
    const url = await serve((_request, response) => {
      if (starts) {
        response.write('{"keys": [');
      }
    });
    await expect(requestJwks(url)).rejects.toThrow("JWKS fetch failed: TimeoutError");
    // One wait for all of it, headers and body.
    expect(waits).toEqual([limits.fetch_s * 1000]);
  });
});

describe("how long a key set is believed", () => {
  const URL = "https://idp.example/jwks";
  const set = (...kids: string[]) => ({ keys: kids.map((kid) => ({ kid })) });

  /** A cache on a clock and an endpoint the test controls. */
  function cacheOf(first: unknown) {
    const world = { now: 1000, answer: first, takes: 0, calls: 0 };
    const cache = new JwksCache({
      now: () => world.now,
      fetch: async () => {
        world.calls += 1;
        world.now += world.takes;
        if (world.answer === undefined) {
          throw new Error("no answer");
        }
        return world.answer;
      },
    });
    return { world, cache };
  }

  it("is as long as the server believes one", () => {
    expect(JWKS_CACHE_TTL_S).toBeLessThanOrEqual(limits.lifespan_s);
    expect(JWKS_STALE_MAX_S).toBe(limits.lifespan_s);
    expect(JWKS_NEGATIVE_TTL_S).toBe(limits.failure_backoff_s);
  });

  it("drops a withdrawn key and takes a rotated one", async () => {
    const { world, cache } = cacheOf(set("old"));
    await cache.get(URL);
    world.answer = set("new");
    world.now += JWKS_CACHE_TTL_S;
    expect(await cache.get(URL)).toEqual(set("new"));
  });

  it("asks an endpoint that never answered no more often than one that did", async () => {
    const { world, cache } = cacheOf(undefined);
    await expect(cache.get(URL)).rejects.toThrow("no answer");
    await expect(cache.get(URL)).rejects.toThrow("the signing keys could not be fetched a moment ago");
    expect(world.calls).toBe(1);
    world.now += JWKS_NEGATIVE_TTL_S;
    await expect(cache.get(URL)).rejects.toThrow("no answer");
    expect(world.calls).toBe(2);
  });

  it("counts the time a failed fetch took", async () => {
    const { world, cache } = cacheOf(set("old"));
    await cache.get(URL);
    world.answer = undefined;
    world.takes = limits.fetch_s;
    world.now += JWKS_CACHE_TTL_S;
    expect(await cache.get(URL)).toEqual(set("old"));
    // The wait before the next runs from its end, not from its start.
    expect(await cache.get(URL)).toEqual(set("old"));
    expect(world.calls).toBe(2);
    // The set may have become too old meanwhile.
    world.now = 1000 + JWKS_STALE_MAX_S - 1;
    await expect(cache.get(URL)).rejects.toThrow("no answer");
  });

  it("asks once for any number of tokens with a key id nobody has", async () => {
    const { world, cache } = cacheOf(set("k1"));
    const config = { ...defaultConfig().jwt, jwks_url: URL } as JwtConfig;
    const part = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
    for (let made = 0; made < 50; made += 1) {
      const token = `${part({ alg: "RS256", kid: `made-up-${made}` })}.${part({ sub: "u1" })}.AQID`;
      await expect(decodeJwt(token, config, { jwks: cache })).rejects.toThrow("no matching key found in JWKS");
    }
    expect(world.calls).toBe(1);
  });
});
