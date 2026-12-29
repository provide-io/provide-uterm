//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where an outbound webhook request goes, down to the socket. */

import { execFile } from "node:child_process";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { Duplex } from "node:stream";
import { text } from "node:stream/consumers";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { assertWebhookTargetAllowed, clearEgressCache, type EgressRoute, webhookDeliveryRoute } from "./index.ts";
import { connectAlongRoute, MAX_ANSWER_BYTES, type OutboundPost, postAlongRoute } from "./send.ts";

interface Dial {
  address: string;
  host_header: string;
  port: number;
  server_name: string | null;
}

interface WireRow {
  name: string;
  url: string;
  resolved: string[] | null;
  unreachable: string[];
  dials: Dial[];
}

interface ProxyRow {
  kind: "session" | "operator";
  proxy: string | null;
  loopback_permitted: boolean;
  target: string;
  outcome: "direct" | "proxy" | "refused";
  addresses?: string[];
  request?: "CONNECT" | "absolute-form";
  authority?: string;
}

const golden = loadGolden<{
  webhook_delivery: WireRow[];
  operator_webhooks: WireRow[];
  egress_proxy: { resolver: Record<string, string[]>; cases: ProxyRow[] };
}>("security_connectors_golden.json");

const wire = new OutboundWire([
  "ops.example",
  "proxy.example",
  "hook.example",
  "internal.example",
  "metadata.example",
  "unknown.example",
  "93.184.216.34",
  "2606:2800:220:1::1",
  "10.0.0.1",
  "::ffff:10.0.0.1",
]);

const PROXY = "http://proxy.example:3128";
const TARGET = "https://hook.example/in?a=b";
const PROXIED: EgressRoute = { addresses: ["10.9.9.9"], proxy: PROXY };

function post(url: string, route: EgressRoute, more: Partial<OutboundPost> = {}) {
  return postAlongRoute({
    url,
    route,
    body: '{"a":1}',
    timeoutS: 5,
    dial: wire.dialler(url.startsWith("https:")),
    ca: wire.ca,
    ...more,
  });
}

beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

describe("the sockets a request opens", () => {
  type Check = (url: string, resolve: () => Promise<string[]>) => Promise<EgressRoute | undefined>;
  const delivery: Check = (url, resolve) => webhookDeliveryRoute(url, { resolve });
  const operator: Check = (url, resolve) => assertWebhookTargetAllowed(url, { resolve }).catch(() => undefined);
  const rows: [string, WireRow, Check][] = [
    ...golden.webhook_delivery.map((row): [string, WireRow, Check] => [`a delivery: ${row.name}`, row, delivery]),
    ...golden.operator_webhooks.map((row): [string, WireRow, Check] => [`an operator's: ${row.name}`, row, operator]),
  ];

  it("replays every row", () => expect(rows).toHaveLength(15));

  it.each(rows)("%s", async (_name, row, check) => {
    const { url, resolved, unreachable, dials } = row;
    if (resolved === null) {
      vi.useFakeTimers();
    }
    const checking = check(url, () => (resolved === null ? new Promise(() => {}) : Promise.resolve(resolved)));
    if (resolved === null) {
      await vi.runAllTimersAsync();
      vi.useRealTimers();
    }
    const route = await checking;
    for (const address of unreachable) {
      wire.unreachable.add(address);
    }
    expect(route === undefined).toBe(dials.length === 0);
    if (route !== undefined) {
      expect((await post(url, route)).status).toBe(200);
    }
    expect(wire.dialled).toEqual(dials.map(({ address, port }) => ({ address, port })));
    const last = dials.at(-1);
    expect(wire.arrived).toMatchObject(
      last === undefined
        ? []
        : [
            {
              at: "endpoint",
              method: "POST",
              target: url.replace(/^https?:..[^/]*/, ""),
              headers: { host: last.host_header },
              body: '{"a":1}',
              // An address is looked for in the certificate and never indicated.
              serverName: last.server_name !== null && /^[\d.]+$/.test(last.server_name) ? false : last.server_name,
            },
          ],
    );
  });
});

describe("an egress proxy", () => {
  const { cases, resolver } = golden.egress_proxy;
  const resolve = async (host: string) => {
    const addresses = resolver[host];
    if (addresses === undefined) {
      throw new Error("no such name");
    }
    return addresses;
  };

  it("replays every row", () => expect(cases).toHaveLength(162));

  it.each(cases)("$kind to $target by $proxy, loopback $loopback_permitted: $outcome", async (row) => {
    const options = { resolve, egressProxyUrl: row.proxy ?? undefined };
    const route = await (row.kind === "session"
      ? webhookDeliveryRoute(row.target, { ...options, allowLoopbackDestinations: row.loopback_permitted })
      : assertWebhookTargetAllowed(row.target, options).catch(() => undefined));
    if (row.outcome === "refused") {
      expect(route).toBeUndefined();
      return;
    }
    if (row.outcome === "direct") {
      expect(route).toEqual({ addresses: row.addresses });
      return;
    }
    expect(route).toEqual({ addresses: resolver["proxy.example"], proxy: row.proxy });
    wire.proxyPort = 3128;
    expect((await post(row.target, route as EgressRoute)).status).toBe(200);
    expect(wire.dialled).toEqual([{ address: "10.9.9.9", port: 3128 }]);
    const [atProxy, atEndpoint] = wire.arrived;
    expect(atProxy?.at).toBe("proxy");
    if (row.request === "CONNECT") {
      expect([atProxy?.method, atProxy?.target]).toEqual(["CONNECT", row.authority]);
      expect([atEndpoint?.at, atEndpoint?.target]).toEqual(["endpoint", "/in"]);
    } else {
      expect([atProxy?.method, atProxy?.target]).toEqual(["POST", `http://${row.authority}/in`]);
      expect(atProxy?.headers.host).toBe(row.authority);
      expect(atEndpoint).toBeUndefined();
    }
  });

  it("is told its credentials, and the endpoint is not", async () => {
    wire.proxyPort = 3128;
    const proxy = "http://ops:hunt%40er2@proxy.example:3128"; // pragma: allowlist secret
    await post(TARGET, { ...PROXIED, proxy });
    await post("http://hook.example/in", { ...PROXIED, proxy });
    const basic = `Basic ${Buffer.from("ops:hunt@er2").toString("base64")}`;
    expect(wire.arrived.map(({ at, headers }) => [at, headers["proxy-authorization"], headers.authorization])).toEqual([
      ["proxy", basic, undefined],
      ["endpoint", undefined, undefined],
      ["proxy", basic, undefined],
    ]);
  });

  it("is spoken to over TLS when its URL says so", async () => {
    wire.proxyPort = 3129;
    wire.proxyTls = true;
    const route = { ...PROXIED, proxy: "https://proxy.example:3129" };
    await post(TARGET, route);
    await post("http://hook.example/in", route);
    expect(wire.arrived.map(({ at, serverName }) => [at, serverName])).toEqual([
      ["proxy", "proxy.example"],
      ["endpoint", "hook.example"],
      ["proxy", "proxy.example"],
    ]);
    // And has to be the one it names.
    await expect(post(TARGET, { ...PROXIED, proxy: "https://other.example:3129" })).rejects.toThrow("altnames");
  });

  it("is never gone around", async () => {
    wire.proxyPort = 3128;
    wire.tunnelStatus = 407;
    const proxy = "http://ops:hunter2@proxy.example:3128"; // pragma: allowlist secret
    await expect(post(TARGET, { ...PROXIED, proxy })).rejects.toThrow(
      /^the egress proxy http:\/\/\*\*\*@proxy\.example:3128 answered 407$/,
    );
    wire.unreachable.add("10.9.9.9");
    await expect(post(TARGET, PROXIED)).rejects.toThrow("refused by 10.9.9.9");
    // It has no address that may be used.
    await expect(post(TARGET, { addresses: [], proxy: PROXY })).rejects.toThrow("no address to dial");
    expect(wire.dialled.map(({ address }) => address)).toEqual(["10.9.9.9", "10.9.9.9"]);
    expect(wire.arrived.map(({ at }) => at)).toEqual(["proxy"]);
  });

  it("takes any 2xx for a tunnel", async () => {
    wire.proxyPort = 3128;
    wire.tunnelStatus = 204;
    expect((await post(TARGET, PROXIED)).status).toBe(200);
    wire.tunnelStatus = 302;
    await expect(post(TARGET, PROXIED)).rejects.toThrow("answered 302");
  });

  it("cannot stand in for the endpoint", async () => {
    wire.proxyPort = 3128;
    await expect(post("https://other.example/in", PROXIED)).rejects.toThrow("altnames");
    expect(wire.arrived.map(({ at }) => at)).toEqual(["proxy"]);
  });

  it("is resolved here, and never at the metadata service", async () => {
    const route = (addresses: string[]) =>
      assertWebhookTargetAllowed(TARGET, { egressProxyUrl: PROXY, resolve: async () => addresses });
    for (const [resolved, dialled] of [
      [
        ["10.9.9.9", "10.9.9.8"],
        ["10.9.9.9", "10.9.9.8"],
      ],
      [["10.9.9.9", "::ffff:169.254.169.254"], []],
      [[], []],
    ] as const) {
      clearEgressCache();
      expect(await route([...resolved])).toEqual({ addresses: dialled, proxy: PROXY });
    }
    expect(await assertWebhookTargetAllowed(TARGET, { egressProxyUrl: "http://[fd00::5]:3128" })).toEqual({
      addresses: ["fd00::5"],
      proxy: "http://[fd00::5]:3128",
    });
  });
});

describe("a request on its way", () => {
  const DIRECT: EgressRoute = { addresses: ["93.184.216.34"] };
  /** A connection to somebody who listens and says nothing. */
  const silence = () => new Duplex({ read: () => {}, write: (_chunk, _encoding, done) => done() });

  it("carries what it was given, and brings back the answer", async () => {
    wire.answer = () => ({ status: 418, headers: { "X-Answer": "yes" }, body: "höchst" });
    const answer = await post(TARGET, DIRECT, { headers: { "X-Asked": "1" }, body: "größer" });
    expect(answer).toMatchObject({ status: 418, headers: { "x-answer": "yes" } });
    expect(answer.body.toString()).toBe("höchst");
    expect(wire.arrived[0]).toMatchObject({
      body: "größer",
      target: "/in?a=b",
      headers: { "x-asked": "1", "content-length": "8", host: "hook.example" },
    });
  });

  it("does not follow a redirect", async () => {
    wire.answer = () => ({ status: 307, headers: { Location: "http://169.254.169.254/" } });
    expect((await post(TARGET, DIRECT)).status).toBe(307);
    expect(wire.dialled).toHaveLength(1);
  });

  it("logs in with the credentials in its URL", async () => {
    await post("http://ops:p%40ss@hook.example/in", DIRECT); // pragma: allowlist secret
    await post("http://ops@hook.example/in", DIRECT);
    expect(wire.arrived.map(({ headers }) => [headers.host, headers.authorization])).toEqual([
      ["hook.example", `Basic ${Buffer.from("ops:p@ss").toString("base64")}`],
      ["hook.example", `Basic ${Buffer.from("ops:").toString("base64")}`],
    ]);
  });

  it("goes to nobody whose certificate names somebody else", async () => {
    await expect(post("https://other.example/in", DIRECT)).rejects.toThrow("altnames");
    await expect(post("https://93.184.216.35/in", DIRECT)).rejects.toThrow("altnames");
    await expect(post(TARGET, DIRECT, { ca: undefined })).rejects.toThrow("self-signed");
    expect(wire.arrived).toEqual([]);
  });

  it("is given up on when no answer comes, and the socket with it", async () => {
    for (const [url, route] of [
      ["http://hook.example/in", DIRECT],
      [TARGET, DIRECT],
      [TARGET, PROXIED],
    ] as const) {
      const silent = silence();
      await expect(post(url, route, { timeoutS: 0.02, dial: async () => silent })).rejects.toThrow(
        "timed out waiting for an answer",
      );
      expect(silent.destroyed).toBe(true);
    }
  });

  it("takes an answer of a mebibyte, and reads on no further", async () => {
    wire.answer = () => ({ body: "x".repeat(MAX_ANSWER_BYTES) });
    expect((await post(TARGET, DIRECT)).body).toHaveLength(MAX_ANSWER_BYTES);

    let sent = 0;
    const endless = new Duplex({
      read() {
        const chunk = sent === 0 ? "HTTP/1.1 200 OK\r\n\r\n" : "x".repeat(65_536);
        sent += chunk.length;
        setImmediate(() => this.push(chunk));
      },
      write: (_chunk, _encoding, done) => done(),
    });
    await expect(post("http://hook.example/in", DIRECT, { dial: async () => endless })).rejects.toThrow(
      "the answer is longer than 1048576 bytes",
    );
    expect(endless.destroyed).toBe(true);
    expect(sent).toBeLessThan(2 * MAX_ANSWER_BYTES);
  });

  it.each([
    [4, "1234", true],
    [5, "12345", false],
    [0, "", true],
  ])(
    "reads no more than %i bytes when that is all that is wanted, and says whether there are more",
    async (readUpTo, body, more) => {
      wire.answer = () => ({ body: "12345" });
      const answer = await post("http://hook.example/in", DIRECT, { readUpTo });
      expect([answer.body.toString(), answer.more]).toEqual([body, more]);
    },
  );

  it("says that there is no more of an answer that is read whole", async () => {
    wire.answer = () => ({ body: "12345" });
    expect((await post("http://hook.example/in", DIRECT)).more).toBe(false);
  });

  it("fails when the connection does", async () => {
    const failing = () => {
      const socket = silence();
      setImmediate(() => socket.destroy(new Error("reset by peer")));
      return socket;
    };
    for (const [url, route] of [
      ["http://hook.example/in", DIRECT],
      [TARGET, DIRECT],
      [TARGET, PROXIED],
    ] as const) {
      await expect(post(url, route, { dial: async () => failing() })).rejects.toThrow("reset by peer");
    }
  });
});

describe("a connection for something that is no request", () => {
  const DIRECT: EgressRoute = { addresses: ["10.0.0.1"] };
  const open = (url: string, route: EgressRoute, more: Partial<OutboundPost> = {}) =>
    connectAlongRoute({ url, route, timeoutS: 5, dial: wire.dialler(url.startsWith("wss:")), ca: wire.ca, ...more });

  /** What the endpoint has heard once a request was written to `connection` by hand. */
  async function heardOver(connection: Duplex) {
    connection.write("GET /by-hand HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    expect(await text(connection)).toMatch(/^HTTP\/1.1 200/);
    return wire.arrived.map(({ at, target, serverName }) => [at, target, serverName]);
  }

  it.each<[string, boolean, EgressRoute, unknown[]]>([
    ["ws://hook.example/t", false, DIRECT, [["endpoint", "/by-hand", null]]],
    ["wss://hook.example/t", true, DIRECT, [["endpoint", "/by-hand", "hook.example"]]],
    [
      "ws://hook.example/t",
      false,
      PROXIED,
      [
        ["proxy", "hook.example:80", null],
        ["endpoint", "/by-hand", null],
      ],
    ],
    [
      "wss://hook.example/t",
      true,
      PROXIED,
      [
        ["proxy", "hook.example:443", null],
        ["endpoint", "/by-hand", "hook.example"],
      ],
    ],
  ])("leads to %s, encrypted %s, along %j", async (url, tls, route, heard) => {
    wire.proxyPort = route === PROXIED ? 3128 : undefined;
    wire.tunnelTls = tls;
    expect(await heardOver(await open(url, route))).toEqual(heard);
  });

  it("leaves no socket behind when it is not to be had", async () => {
    const dialled: Duplex[] = [];
    const dial: OutboundPost["dial"] = async (...where) => {
      const socket = await wire.dialler(true)(...where);
      dialled.push(socket);
      return socket;
    };
    await expect(open("wss://elsewhere.example/", DIRECT, { dial })).rejects.toThrow("altnames");
    wire.proxyPort = 3128;
    wire.tunnelStatus = 403;
    await expect(open("wss://hook.example/", PROXIED, { dial })).rejects.toThrow("403");
    await expect(
      open("ws://hook.example/", DIRECT, { signal: AbortSignal.abort(new Error("over")), dial }),
    ).rejects.toThrow("over");
    expect(dialled.map(({ destroyed }) => destroyed)).toEqual([true, true, true]);
  });

  it("is its owner's once it is there", async () => {
    const over = new AbortController();
    const connection = await open("ws://hook.example/", DIRECT, { signal: over.signal, timeoutS: 0.2 });
    over.abort();
    await new Promise((resolve) => setTimeout(resolve, 250));
    expect(await heardOver(connection)).toHaveLength(1);
  });
});

describe("a proxy the environment names", () => {
  // Read by Node when it starts, so it takes a process of its own.
  const SCRIPT = `
    const [target, egress] = process.argv.slice(1);
    const { postAlongRoute } = await import(egress);
    const answer = await postAlongRoute({ url: target, route: { addresses: ["127.0.0.1"] }, body: "{}", timeoutS: 5 });
    const ambient = await fetch(target, { method: "POST", body: "{}" });
    console.log(JSON.stringify([answer.body.toString(), await ambient.text()]));
  `;

  it("carries nothing the guard rules on", async () => {
    const listening = await Promise.all(
      ["the endpoint", "the proxy"].map(async (name) => {
        const server = createServer((_request, response) => response.end(name));
        server.on("connect", (_request, socket) => socket.end("HTTP/1.1 502 \r\n\r\n"));
        await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
        return { server, port: (server.address() as AddressInfo).port };
      }),
    );
    try {
      const [endpoint, proxy] = listening.map(({ port }) => `http://127.0.0.1:${port}`);
      const names = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"].flatMap((name) => [name, name.toLowerCase()]);
      const { stdout } = await promisify(execFile)(
        process.execPath,
        [
          "--input-type=module",
          "--eval",
          SCRIPT,
          `${endpoint}/in`,
          fileURLToPath(new URL("./send.ts", import.meta.url)),
        ],
        {
          env: {
            ...process.env,
            NODE_USE_ENV_PROXY: "1",
            NO_PROXY: "",
            no_proxy: "",
            ...Object.fromEntries(names.map((name) => [name, proxy])),
          },
        },
      );
      // The second shows that the settings do work, on what does heed them.
      expect(JSON.parse(stdout)).toEqual(["the endpoint", "the proxy"]);
    } finally {
      for (const { server } of listening) {
        server.closeAllConnections();
        server.close();
      }
    }
  });
});
