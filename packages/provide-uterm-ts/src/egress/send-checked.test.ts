//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** One request to a URL the operator configured: the way there, the time it has, and what counts as an answer. */

import { Duplex } from "node:stream";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { type CheckedRequest, clearEgressCache, sendChecked } from "./index.ts";

const wire = new OutboundWire(["ops.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const send = (more: Partial<CheckedRequest> = {}) =>
  sendChecked({
    method: "GET",
    url: "https://ops.example/keys",
    timeoutS: 5,
    resolve: async () => ["10.0.0.1"],
    dial: wire.dialler(true),
    ca: wire.ca,
    ...more,
  });

/** A connection nothing ever comes back on. */
const silence = () => new Duplex({ read() {}, write: (_chunk, _encoding, done) => done() });

describe("a request to what the operator configured", () => {
  it("asks for no compression and sends no body it was not given", async () => {
    wire.answer = () => ({ body: "here" });
    expect((await send()).body.toString()).toBe("here");
    const [arrived] = wire.arrived;
    expect(arrived).toMatchObject({
      method: "GET",
      target: "/keys",
      body: "",
      headers: { "accept-encoding": "identity" },
    });
    expect(arrived?.headers).not.toHaveProperty("content-length");
  });

  it("posts what it is given", async () => {
    await send({ method: "POST", body: "{}", headers: { "X-One": "1" } });
    expect(wire.arrived).toMatchObject([
      { method: "POST", body: "{}", headers: { "x-one": "1", "content-length": "2" } },
    ]);
  });

  it("goes nowhere the guard refuses", async () => {
    await expect(send({ resolve: async () => ["169.254.169.254"] })).rejects.toThrow("metadata");
    expect(wire.dialled).toEqual([]);
  });

  it("takes no compressed answer, unless the status is all it wants", async () => {
    wire.answer = () => ({ headers: { "Content-Encoding": "gzip" }, body: "small" });
    await expect(send()).rejects.toThrow("the answer is compressed, which was not asked for");
    expect((await send({ statusOnly: true })).status).toBe(200);
    wire.answer = () => ({ headers: { "Content-Encoding": "identity" }, body: "small" });
    expect((await send()).body.toString()).toBe("small");
  });

  it("takes forever for as long as it can wait", async () => {
    expect((await send({ timeoutS: Number.POSITIVE_INFINITY })).status).toBe(200);
    expect((await send({ timeoutS: 1e9 })).status).toBe(200);
  });

  it("gives up as soon as it is told to", async () => {
    const ending = new AbortController();
    const removed = vi.spyOn(ending.signal, "removeEventListener");
    const asked = send({ timeoutS: 5, resolve: () => new Promise(() => {}), signal: ending.signal });
    ending.abort();
    await expect(asked).rejects.toThrow("given up");
    expect(removed).toHaveBeenCalledTimes(1);
    const resolve = vi.fn(async () => ["10.0.0.1"]);
    await expect(send({ resolve, signal: ending.signal })).rejects.toThrow("aborted");
    expect(resolve).not.toHaveBeenCalled();
  });

  it("has so long for the lookup", async () => {
    await expect(send({ timeoutS: 0.02, resolve: () => new Promise(() => {}) })).rejects.toThrow("timed out");
  });

  it("has so long for all the addresses together, and dials no more of them after that", async () => {
    const dialled: [string, boolean][] = [];
    let failed: ((reason: Error) => void) | undefined;
    const asked = send({
      timeoutS: 0.05,
      resolve: async () => ["10.0.0.1", "10.0.0.2", "10.0.0.3"],
      dial: (address, _port, timeoutS) => {
        dialled.push([address, timeoutS <= 0.05]);
        return new Promise((_resolve, reject) => {
          if (address === "10.0.0.1") {
            reject(new Error("refused"));
          }
          failed = reject;
        });
      },
    });
    await expect(asked).rejects.toThrow("timed out");
    failed?.(new Error("refused at last"));
    await new Promise((resolve) => setImmediate(resolve));
    expect(dialled).toEqual([
      ["10.0.0.1", true],
      ["10.0.0.2", true],
    ]);
  });

  it("has so long for the answer, and hangs up then", async () => {
    const silent = silence();
    const asked = send({ url: "http://ops.example/keys", timeoutS: 0.02, dial: async () => silent });
    await expect(asked).rejects.toThrow("timed out");
    await new Promise((resolve) => setImmediate(resolve));
    expect(silent.destroyed).toBe(true);
  });

  it("hangs up on whoever accepts too late", async () => {
    const late = silence();
    let accept: ((socket: Duplex) => void) | undefined;
    const asked = send({
      timeoutS: 0.02,
      dial: () =>
        new Promise((resolve) => {
          accept = resolve;
        }),
    });
    await expect(asked).rejects.toThrow("timed out");
    accept?.(late);
    await new Promise((resolve) => setImmediate(resolve));
    expect(late.destroyed).toBe(true);
  });
});
