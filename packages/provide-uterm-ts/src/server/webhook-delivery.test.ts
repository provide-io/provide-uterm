//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where the events of a webhook go, how often it is tried, and what ends it. */

import { Duplex } from "node:stream";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { NOW } from "../testing/served.ts";
import { known } from "../testing/socket-harness.ts";
import type { AppServices } from "./feature.ts";
import { SessionHub } from "./session-hub.ts";
import { SessionWebhooks } from "./session-webhooks.ts";

type Item = Record<string, unknown>;

const URL_AT_HOOK = "http://ops:hunter2@hook.example/in?key=k3y"; // pragma: allowlist secret
const HERE = "http://127.0.0.1:8080/in";
const READER = { principal: known("root", ["admin"]) };

const wire = new OutboundWire(["hook.example", "93.184.216.34", "2606:2800:220:1::1"]);

beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

const started: SessionWebhooks[] = [];
afterEach(async () => {
  await Promise.all(started.splice(0).map((webhooks) => webhooks.shutdown()));
});

/** The webhooks of the session `s`, which has a worker, and what is counted, logged and waited for. */
function webhooks({
  resolve = async () => ["93.184.216.34"],
  tls = false,
  proxy = null,
  shareEnds = [],
  allowLoopback = true,
  pause = async () => undefined,
  dial = wire.dialler(tls),
}: {
  resolve?: (host: string) => Promise<string[]>;
  tls?: boolean;
  proxy?: string | null;
  shareEnds?: AppServices["shareEnds"];
  allowLoopback?: boolean;
  pause?: (seconds: number, signal: AbortSignal) => Promise<unknown>;
  dial?: (address: string, port: number, timeoutS: number) => Promise<Duplex>;
} = {}) {
  const counted: string[] = [];
  const said: { message: string; fields: Item }[] = [];
  const paused: number[] = [];
  const log = (fields: Item, message: string) => void said.push({ message, fields });
  const logger = { trace: log, debug: log, info: log, warn: log, error: log } as unknown as Logger;
  const hub = new SessionHub({ logger, onMetric: (name) => void counted.push(name) });
  hub.registerWorker("s", { sendText: async () => undefined }, "open");
  const app = {
    hub,
    logger,
    shareEnds,
    clock: () => NOW,
    allowLoopbackDestinations: allowLoopback,
    config: { security: { egress_proxy_url: proxy } },
  } as unknown as AppServices;
  const made = new SessionWebhooks(app, {
    resolve,
    dial,
    ca: wire.ca,
    pause: (seconds, signal) => {
      paused.push(seconds);
      return pause(seconds, signal);
    },
  });
  started.push(made);
  const events = () => counted.filter((name) => name.startsWith("webhook_"));
  /** Have something happen, and wait until `finished` things came of it. */
  const happen = async (finished: () => boolean) => {
    hub.events.append("s", "note", { text: "x" });
    await vi.waitFor(() => expect(finished()).toBe(true), { interval: 1 });
  };
  return { made, hub, said, paused, events, happen };
}

const spoken = (said: { message: string; fields: Item }[], message: string) =>
  said.filter((one) => one.message === message);

describe("the addresses a delivery dials", () => {
  const { webhook_delivery: rows } = loadGolden<{
    webhook_delivery: {
      name: string;
      url: string;
      resolved: string[] | null;
      unreachable: string[];
      dials: { address: string; port: number; host_header: string }[];
    }[];
  }>("security_connectors_golden.json");

  it("replays every row", () => expect(rows).toHaveLength(10));

  it.each(rows.filter(({ resolved }) => resolved !== null))("are those that were judged: $name", async (row) => {
    const { made, happen, events } = webhooks({
      resolve: async () => row.resolved as string[],
      tls: row.url.startsWith("https:"),
      allowLoopback: false,
    });
    for (const address of row.unreachable) {
      wire.unreachable.add(address);
    }
    made.register("s", { url: row.url }, READER);
    await happen(() => wire.arrived.length + events().length > 0);
    expect(wire.dialled).toEqual(row.dials.map(({ address, port }) => ({ address, port })));
    expect(events()).toEqual(row.dials.length === 0 ? ["webhook_delivery_blocked_total"] : []);
    expect(wire.arrived[0]?.headers.host).toBe(row.dials.at(-1)?.host_header);
  });

  it("are looked up for each event, and refused three times in a row before that is the end", async () => {
    const answers = [["10.0.0.1"], ["10.0.0.1"], ["93.184.216.34"], ["10.0.0.1"], ["10.0.0.1"], ["10.0.0.1"]];
    const { made, happen, events, said } = webhooks({ resolve: async () => answers.shift() as string[] });
    made.register("s", { url: URL_AT_HOOK }, READER);
    for (let at = 1; at <= 2; at += 1) {
      await happen(() => events().length === at);
    }
    await happen(() => wire.arrived.length === 1);
    for (let at = 3; at <= 5; at += 1) {
      expect(made.list("s")).toHaveLength(1);
      await happen(() => events().length >= at);
    }
    await vi.waitFor(() => expect(made.list("s")).toEqual([]));
    expect(events()).toEqual([...Array(5).fill("webhook_delivery_blocked_total"), "webhook_auto_unregistered_total"]);
    expect(spoken(said, "webhook_auto_unregistered")).toEqual([
      {
        message: "webhook_auto_unregistered",
        fields: {
          webhook_id: expect.any(String),
          url: "http://***@hook.example/in?***",
          reason: "ssrf_guard_threshold",
          count: 3,
        },
      },
    ]);
    expect(spoken(said, "webhook_delivery_blocked")[0]).toMatchObject({ fields: { reason: "unsafe_destination" } });
  });

  it("are the proxy's when there is one, but for this machine", async () => {
    const { made, happen } = webhooks({
      resolve: async (host) => (host === "proxy.example" ? ["10.9.9.9"] : []),
      proxy: "http://proxy.example:3128",
    });
    wire.proxyPort = 3128;
    const { webhook_id: first } = made.register("s", { url: "http://hook.example/in" }, READER);
    await happen(() => wire.arrived.length === 1);
    expect(wire.dialled).toEqual([{ address: "10.9.9.9", port: 3128 }]);
    expect(wire.arrived[0]).toMatchObject({ at: "proxy", target: "http://hook.example/in" });
    await made.unregister("s", first);
    made.register("s", { url: HERE }, READER);
    await happen(() => wire.arrived.length === 2);
    expect(wire.dialled.at(-1)).toEqual({ address: "127.0.0.1", port: 8080 });
  });
});

describe("a session that is shared through a tunnel", () => {
  it.each([
    ["not known to be", undefined, true],
    ["until now", NOW, true],
    ["for a while", NOW + 1, false],
    ["who knows how long", Number.NaN, false],
  ])("sends nothing to this machine meanwhile: shared %s", async (_long, end, sent) => {
    const { made, happen, events, said } = webhooks({
      shareEnds: [() => undefined, (id) => (id === "s" ? end : undefined)],
    });
    made.register("s", { url: HERE }, READER);
    for (let at = 1; at <= 4; at += 1) {
      await happen(() => (sent ? wire.arrived : events()).length === at);
    }
    expect(new Set(events())).toEqual(new Set(sent ? [] : ["webhook_delivery_blocked_tunnel_total"]));
    expect(wire.dialled).toHaveLength(sent ? 4 : 0);
    expect(spoken(said, "webhook_delivery_blocked")[0]?.fields.reason).toBe(
      sent ? undefined : "loopback_destination_while_tunnel_shared",
    );
    // That is nothing against the endpoint.
    expect(made.list("s")).toHaveLength(1);
  });

  it("is judged when the address is known, and still sends elsewhere", async () => {
    let end: number | undefined;
    const { made, happen, events } = webhooks({
      shareEnds: [() => end],
      resolve: async (host) => {
        end = NOW + 1;
        return [host === "local.example" ? "127.0.0.1" : "93.184.216.34"];
      },
    });
    made.register("s", { url: "http://local.example/" }, READER);
    await happen(() => events().length === 1);
    expect(events()).toEqual(["webhook_delivery_blocked_tunnel_total"]);
    made.register("s", { url: "http://hook.example/" }, READER);
    await happen(() => wire.arrived.length === 1);
  });
});

describe("a delivery that fails", () => {
  it("is tried again after a while, and given up after four times", async () => {
    const { made, happen, events, said, paused } = webhooks();
    const statuses = [500, 302];
    wire.answer = () => ({ status: statuses.shift() ?? 404, headers: { Location: "http://elsewhere.example/" } });
    made.register("s", { url: URL_AT_HOOK, secret: "s3cret" }, READER); // pragma: allowlist secret
    await happen(() => events().includes("webhook_delivery_giving_up_total"));
    expect(paused).toEqual([0.5, 1, 2]);
    expect(events()).toEqual([...Array(4).fill("webhook_delivery_failed_total"), "webhook_delivery_giving_up_total"]);
    // The same each time, and nowhere else.
    expect(new Set(wire.arrived.map(({ body, headers }) => `${headers.host} ${body}`)).size).toBe(1);
    expect(spoken(said, "webhook_delivery_failed").map(({ fields }) => [fields.status, fields.attempt])).toEqual([
      [500, 1],
      [302, 2],
      [404, 3],
      [404, 4],
    ]);
    expect(spoken(said, "webhook_delivery_giving_up")).toHaveLength(1);
    expect(JSON.stringify(said)).not.toMatch(/hunter2|k3y|s3cret/);
    wire.answer = () => ({});
    await happen(() => wire.arrived.length === 5);
    expect(made.list("s")).toHaveLength(1);
  });

  it("is tried again when nobody is there", async () => {
    const { made, happen, events, said } = webhooks({
      pause: async () => void (wire.dialled.length === 3 && wire.unreachable.clear()),
    });
    wire.unreachable.add("93.184.216.34");
    made.register("s", { url: URL_AT_HOOK }, READER);
    await happen(() => wire.arrived.length === 1);
    expect(events()).toEqual([]);
    expect(spoken(said, "webhook_delivery_error").map(({ fields }) => fields.attempt)).toEqual([1, 2, 3]);
    expect(spoken(said, "webhook_delivery_error").map(({ fields }) => fields.error)).toEqual(Array(3).fill("Error"));
  });

  it("waits by the clock unless a test says otherwise", async () => {
    const { hub } = webhooks();
    const app = { hub, shareEnds: [], clock: () => NOW, allowLoopbackDestinations: true } as unknown as AppServices;
    const made = new SessionWebhooks(
      { ...app, config: { security: { egress_proxy_url: null } } },
      {
        dial: wire.dialler(false),
      },
    );
    started.push(made);
    let status = 500;
    wire.answer = () => ({ status });
    made.register("s", { url: HERE }, READER);
    const before = performance.now();
    hub.events.append("s", "note", {});
    await vi.waitFor(() => expect(wire.arrived).toHaveLength(1));
    status = 200;
    await vi.waitFor(() => expect(wire.arrived).toHaveLength(2), { timeout: 2000 });
    expect(performance.now() - before).toBeGreaterThan(400);
  });

  it("is not tried again once the webhook has ended", async () => {
    let waiting = false;
    const { made, happen, events } = webhooks({
      pause: (_seconds, signal) => {
        waiting = true;
        return new Promise((_resolve, reject) => {
          signal.addEventListener("abort", () => reject(signal.reason));
        });
      },
    });
    wire.answer = () => ({ status: 500 });
    const { webhook_id: id } = made.register("s", { url: HERE }, READER);
    await happen(() => waiting);
    expect(await made.unregister("s", id)).toBe(true);
    expect(wire.arrived).toHaveLength(1);
    expect(events()).toEqual(["webhook_delivery_failed_total"]);
  });

  it.each(["before it is dialled", "while it is under way"])("is cut off with the webhook: %s", async (when) => {
    let found = (_addresses: string[]): void => undefined;
    let asked = false;
    let written = false;
    const { made, happen, events, said } = webhooks({
      // Somebody who takes everything and says nothing.
      dial: async () =>
        new Duplex({
          read: () => undefined,
          write: (_chunk, _encoding, done) => {
            written = true;
            done();
          },
        }),
      resolve: () => {
        asked = true;
        return new Promise((resolve) => {
          found = resolve;
        });
      },
    });
    const { webhook_id: id } = made.register("s", { url: "http://hook.example/" }, READER);
    await happen(() => asked);
    if (when === "while it is under way") {
      found(["93.184.216.34"]);
      await vi.waitFor(() => expect(written).toBe(true));
    }
    const ended = made.unregister("s", id);
    found(["93.184.216.34"]);
    expect(await ended).toBe(true);
    expect(events()).toEqual([]);
    expect(said).toEqual([]);
  });
});

describe("the answer to a delivery", () => {
  const { answer_limit: rows } = loadGolden<{
    answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
  }>("webhookanswers_golden.json");
  const mine = rows.filter(({ webhook }) => webhook === "session_webhook");

  it("replays every row", () => expect(mine).toHaveLength(3));

  it.each(mine)("may be of any length: $padded_to", async ({ body, padded_to: length, taken }) => {
    expect(taken).toBe(true);
    const { made, happen, events, paused } = webhooks();
    wire.answer = () => ({ body: body.padEnd(length) });
    made.register("s", { url: URL_AT_HOOK }, READER);
    await happen(() => wire.arrived.length === 1);
    await happen(() => wire.arrived.length === 2);
    expect([events(), paused]).toEqual([[], []]);
  });
});
