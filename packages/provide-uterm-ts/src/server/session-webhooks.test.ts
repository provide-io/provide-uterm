//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who is told what happens in a session, asked for over HTTP and delivered to an endpoint on this machine. */

import { randomBytes } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, bearer, NOW, OPERATOR, serve, VIEWER } from "../testing/served.ts";
import { type FakeSocket, joinWorker, WORKER_TOKEN } from "../testing/socket-harness.ts";
import type { BootstrapOptions, BootstrappedServer } from "./bootstrap.ts";
import { MAX_WATCHERS_PER_WORKER } from "./event-subscription.ts";

type Document = Record<string, unknown>;

const { event_types: EVENT_TYPES, lives: LIVES } = loadGolden<{
  event_types: { event_types: unknown; status: number; detail?: string; listed: number }[];
  lives: { name: string; event_types: string[] | null; steps: string[]; delivered: string[]; listed: boolean }[];
}>("sessionwebhooks_golden.json");

const HOOKS = "/api/sessions/s1/webhooks";
const PUBLIC_URL = "https://93.184.216.34/in";
const HEX_ID = /^[0-9a-f]{32}$/;

/** What `hook.example` resolves to, and what happens while it does. */
let lookup: () => Promise<string>;
vi.mock("node:dns/promises", () => ({ lookup: async () => [{ address: await lookup(), family: 4 }] }));

/** What arrived at the endpoint. */
let arrived: { headers: Record<string, string | string[] | undefined>; body: string }[] = [];
let endpoint: Server;
let url: string;
const sockets: FakeSocket[] = [];

beforeAll(async () => {
  endpoint = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) {
      body += chunk;
    }
    arrived.push({ headers: request.headers, body });
    response.end();
  });
  await new Promise<void>((resolve) => void endpoint.listen(0, "127.0.0.1", resolve));
  url = `http://127.0.0.1:${(endpoint.address() as AddressInfo).port}/in`;
});
afterAll(() => {
  endpoint.closeAllConnections();
  endpoint.close();
});
afterEach(async () => {
  await Promise.all(sockets.splice(0).map((socket) => socket.leave()));
  arrived = [];
});

/** A server with the session `s1`, which olga has, and its worker. */
async function build(document: Document = {}, options: BootstrapOptions = {}) {
  const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
  const server = serve([{ session_id: "s1", owner: "olga" }], { auth, ...document }, options);
  return { server, worker: await connected(server) };
}

async function connected(server: BootstrappedServer): Promise<FakeSocket> {
  const worker = await joinWorker(server.hub, "s1");
  sockets.push(worker);
  return worker;
}

/** Have the terminal of `worker` show `screen`. */
const show = (worker: FakeSocket, screen: string) => worker.say({ type: "snapshot", screen, cols: 80, rows: 25 });

/** The screens that have arrived, once there are `count`. */
async function delivered(count: number): Promise<string[]> {
  await vi.waitFor(() => expect(arrived.length).toBeGreaterThanOrEqual(count));
  return arrived.map(({ body }) => JSON.parse(body).event.data.screen);
}

/** Long enough for a delivery that must not come. */
const aWhile = () => new Promise((resolve) => setTimeout(resolve, 100));

describe("a webhook", () => {
  it("is registered, listed without its credentials, and ended", async () => {
    const { server } = await build();
    const sent = {
      url: "https://ops:hunter2@93.184.216.34/in?key=k", // pragma: allowlist secret
      event_types: ["snapshot", "term", "snapshot"],
      pattern: "done",
      secret: "s",
    };
    const { status, body } = await ask(server, "POST", HOOKS, sent, OPERATOR);
    expect(status).toBe(200);
    expect(body).toEqual({
      webhook_id: expect.stringMatching(HEX_ID),
      session_id: "s1",
      url: "https://***@93.184.216.34/in?***",
      event_types: ["snapshot", "term"],
      pattern: "done",
    });
    const plain = (await ask(server, "POST", HOOKS, { url: PUBLIC_URL, event_types: null })).body;
    expect(plain).toMatchObject({ url: PUBLIC_URL, event_types: null, pattern: null });
    expect(await ask(server, "GET", HOOKS)).toEqual({ status: 200, body: { webhooks: [body, plain] } });

    const one = `${HOOKS}/${body.webhook_id}`;
    expect(await ask(server, "DELETE", one)).toEqual({
      status: 200,
      body: { ok: true, webhook_id: body.webhook_id },
    });
    expect(await ask(server, "DELETE", one)).toEqual({
      status: 404,
      body: { detail: `unknown webhook: ${body.webhook_id}` },
    });
    expect((await ask(server, "GET", HOOKS)).body).toEqual({ webhooks: [plain] });
  });

  it("is ended once, however often that is asked for at once", async () => {
    const { server } = await build();
    const { webhook_id: id } = (await ask(server, "POST", HOOKS, { url })).body;
    const ended = await Promise.all([1, 2].map(() => ask(server, "DELETE", `${HOOKS}/${id}`)));
    expect(ended.map(({ status }) => status).sort()).toEqual([200, 404]);
  });

  it.each([
    ["POST", HOOKS],
    ["GET", HOOKS],
    ["DELETE", `${HOOKS}/w`],
  ])("is not for somebody who may not change the session: %s %s", async (method, path) => {
    const { server } = await build();
    const body = method === "POST" ? {} : undefined;
    for (const caller of [VIEWER, bearer("otto", ["operator"])]) {
      expect(await ask(server, method, path, body, caller)).toEqual({
        status: 403,
        body: { detail: "insufficient privileges" },
      });
    }
    expect(await ask(server, method, path.replace("s1", "nope"), body)).toEqual({
      status: 404,
      body: { detail: "unknown session: nope" },
    });
  });

  it("of another session is as unknown as one that never was", async () => {
    const server = serve([{ session_id: "s1" }, { session_id: "s2" }]);
    const { webhook_id: id } = (await ask(server, "POST", HOOKS, { url: PUBLIC_URL })).body;
    const elsewhere = await ask(server, "DELETE", `/api/sessions/s2/webhooks/${id}`);
    expect(elsewhere).toEqual({ status: 404, body: { detail: `unknown webhook: ${id}` } });
    expect((await ask(server, "GET", "/api/sessions/s2/webhooks")).body).toEqual({ webhooks: [] });
    expect((await ask(server, "GET", HOOKS)).body.webhooks).toHaveLength(1);
  });

  it.each<[Document | string, string]>([
    ["[]", "request body must be a JSON object"],
    [{}, "url is required"],
    [{ url: "" }, "url is required"],
    [{ url: 7 }, "url is required"],
    [{ url: "ftp://hook.example/" }, "webhook url must use http or https"],
    [{ url: "http:///in" }, "webhook url must include a host"],
    [{ url: "http://169.254.169.254/" }, "webhook url host is not allowed"],
    [{ url: "http://10.0.0.1/" }, "webhook url host is not allowed"],
    [{ url: PUBLIC_URL, pattern: 1 }, "webhook pattern must be a string"],
    [{ url: PUBLIC_URL, pattern: "(" }, "invalid pattern: not a valid regex"],
    [{ url: PUBLIC_URL, pattern: "(a+)+$" }, "invalid pattern: may take too long"],
    [{ url: PUBLIC_URL, secret: 1 }, "secret must be a string"],
  ])("is refused: %j", async (body, detail) => {
    const { server } = await build();
    expect(await ask(server, "POST", HOOKS, body)).toEqual({ status: 422, body: { detail } });
    expect((await ask(server, "GET", HOOKS)).body).toEqual({ webhooks: [] });
  });

  it("is one of so many watchers", async () => {
    const { server } = await build();
    for (let at = 0; at < MAX_WATCHERS_PER_WORKER; at += 1) {
      expect((await ask(server, "POST", HOOKS, { url: PUBLIC_URL })).status).toBe(200);
    }
    const { status, body } = await ask(server, "POST", HOOKS, { url: PUBLIC_URL });
    expect([status, body.detail]).toEqual([429, "too many watchers of this session"]);
    const [first] = (await ask(server, "GET", HOOKS)).body.webhooks;
    await ask(server, "DELETE", `${HOOKS}/${first.webhook_id}`);
    expect((await ask(server, "POST", HOOKS, { url: PUBLIC_URL })).status).toBe(200);
  });

  it.each(EVENT_TYPES)("asks for events as $event_types: $status", async ({ event_types, status, detail, listed }) => {
    const server = serve();
    const answer = await ask(server, "POST", HOOKS, { url: PUBLIC_URL, event_types });
    expect([answer.status, answer.body.detail]).toEqual([status, detail]);
    expect((await ask(server, "GET", HOOKS)).body.webhooks).toHaveLength(listed);
  });

  it.each<[string, Document, number]>([
    ["where only this machine can ask", {}, 200],
    ["where others can", { host: "0.0.0.0" }, 422],
  ])("may go to this machine %s", async (_where, server, status) => {
    const built = serve(undefined, { server });
    expect((await ask(built, "POST", HOOKS, { url })).status).toBe(status);
  });
});

describe("what a webhook is sent", () => {
  it("is each event, signed", async () => {
    const { server, worker } = await build();
    const { webhook_id: id } = (await ask(server, "POST", HOOKS, { url, secret: "s" })).body;
    await show(worker, "hello");
    await delivered(1);
    const [{ headers, body }] = arrived as [(typeof arrived)[0]];
    expect(JSON.parse(body)).toMatchObject({
      webhook_id: id,
      session_id: "s1",
      event: { worker_id: "s1", type: "snapshot", data: { screen: "hello" } },
      timestamp: NOW,
    });
    expect(headers["content-type"]).toBe("application/json");
    const [signature, timestamp] = [headers["x-uterm-signature"], headers["x-uterm-timestamp"]].map(String);
    expect(verifyWebhookSignature("s", Buffer.from(body), signature, timestamp, { now: NOW })).toBe(true);
    expect(verifyWebhookSignature("t", Buffer.from(body), signature, timestamp, { now: NOW })).toBe(false);
  });

  it.each([
    ["127.0.0.1", 1],
    ["0.0.0.0", 0],
  ])("goes to this machine from a server on %s: %i", async (host, count) => {
    const token = randomBytes(32).toString("hex");
    const auth = { ...JWT_AUTH, worker_bearer_token: token };
    const log = recording();
    const { server } = await build(
      { auth, server: { host, public_base_url: "https://uterm.example" } },
      { logger: log.logger },
    );
    const worker = await joinWorker(server.hub, "s1", token);
    sockets.push(worker);
    lookup = async () => "93.184.216.34";
    const target = url.replace("127.0.0.1", "hook.example");
    expect((await ask(server, "POST", HOOKS, { url: target, event_types: ["snapshot"] })).status).toBe(200);
    // The name has moved since.
    lookup = async () => "127.0.0.1";
    clearEgressCache();
    await show(worker, "hello");
    const blocked = () => log.events("webhook_delivery_blocked").map(({ reason }) => reason);
    await vi.waitFor(() => expect(arrived.length + blocked().length).toBe(1));
    expect(blocked()).toEqual(count === 0 ? ["unsafe_destination"] : []);
  });

  it("is what happens from the answer to its registration on", async () => {
    const { server } = await build();
    const request = new Request(`http://127.0.0.1${HOOKS}`, {
      method: "POST",
      headers: { ...ADMIN, "content-type": "application/json" },
      body: JSON.stringify({ url }),
    });
    const answer = await server.app.handle(request);
    // In the same turn: nobody has had the time to begin anything.
    void server.hub.appendEvent("s1", "snapshot", { screen: "at once" });
    expect(answer.status).toBe(200);
    expect(await delivered(1)).toEqual(["at once"]);
  });

  it("is not signed without a secret", async () => {
    const { server, worker } = await build();
    await ask(server, "POST", HOOKS, { url, secret: "" });
    await show(worker, "hello");
    await delivered(1);
    expect(arrived[0]?.headers).not.toHaveProperty("x-uterm-signature");
    expect(arrived[0]?.headers).not.toHaveProperty("x-uterm-timestamp");
  });

  it("is what was asked for", async () => {
    const { server, worker } = await build();
    await ask(server, "POST", HOOKS, { url, event_types: ["snapshot"], pattern: "do.e" });
    await worker.type("done, but no screen");
    await show(worker, "busy");
    await show(worker, "done");
    await ask(server, "GET", HOOKS);
    expect(await delivered(1)).toEqual(["done"]);
    await aWhile();
    expect(arrived).toHaveLength(1);
  });

  it.each(LIVES)("goes on for as long as the session: $name", async (row) => {
    const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
    const server = serve([{ session_id: "s1", owner: "olga" }], { auth });
    const types = row.event_types === null ? {} : { event_types: row.event_types };
    const register = async () => {
      expect((await ask(server, "POST", HOOKS, { url, ...types })).status).toBe(200);
    };
    if (!row.steps.includes("register")) {
      await register();
    }
    let worker: FakeSocket | undefined;
    const steps: Record<string, () => unknown> = {
      register,
      wait: aWhile,
      connect: async () => {
        worker = await connected(server);
      },
      disconnect: () => worker?.leave(),
      "disconnect at once": async () => {
        const left = worker?.leave();
        worker = await connected(server);
        await left;
      },
      kick: async () => {
        expect((await ask(server, "POST", "/worker/s1/disconnect_worker", {})).status).toBe(200);
      },
      delete: () => ask(server, "DELETE", "/api/sessions/s1"),
    };
    const screens = () =>
      arrived
        .map(({ body }) => JSON.parse(body).event)
        .filter(({ type }) => type === "snapshot")
        .map(({ data }) => data.screen);
    for (const step of row.steps) {
      const { [step]: known = () => show(must(worker, "a worker"), step.slice("show ".length)) } = steps;
      await known();
      if (row.delivered.includes(step.slice("show ".length))) {
        // Before the session goes, and what was not sent yet with it.
        await vi.waitFor(() => expect(screens()).toContain(step.slice("show ".length)));
      }
    }
    const { status, body } = await ask(server, "GET", HOOKS);
    expect(status === 200 && body.webhooks.length > 0).toBe(row.listed);
    await aWhile();
    expect(screens()).toEqual(row.delivered);
  });

  it("is what whoever registered it may see, and nothing when that is not known", async () => {
    let known = true;
    const { server, worker } = await build(
      {},
      {
        outputPolicy: async ({ role }) => {
          if (!known) {
            throw new Error("nobody knows");
          }
          return role === "admin" ? [] : [{ pattern: "42", replacement: "**" }];
        },
      },
    );
    await ask(server, "POST", HOOKS, { url, event_types: ["snapshot"], pattern: "is" }, OPERATOR);
    await ask(server, "POST", HOOKS, { url, event_types: ["snapshot"], pattern: "42" }, OPERATOR);
    await show(worker, "it is 42");
    expect(await delivered(1)).toEqual(["it is **"]);
    known = false;
    await show(worker, "it is 43");
    await aWhile();
    known = true;
    await show(worker, "it is 44");
    expect(await delivered(2)).toEqual(["it is **", "it is 44"]);
  });
});

describe("the end of a webhook", () => {
  it("comes with the end of the server", async () => {
    const { server, worker } = await build();
    const stop = await server.app.start();
    await ask(server, "POST", HOOKS, { url });
    await stop();
    await show(worker, "too late");
    await aWhile();
    expect(arrived).toEqual([]);
    expect((await ask(server, "GET", HOOKS)).body).toEqual({ webhooks: [] });
  });

  it("comes when the session changes hands before it is made", async () => {
    const { server } = await build();
    lookup = async () => {
      await ask(server, "PATCH", "/api/sessions/s1", { owner: "otto" });
      return "93.184.216.34";
    };
    const { status, body } = await ask(server, "POST", HOOKS, { url: "https://hook.example/" }, OPERATOR);
    expect([status, body.detail]).toEqual([403, "insufficient privileges"]);
    lookup = async () => {
      await ask(server, "PATCH", "/api/sessions/s1", { owner: "olga" });
      return "93.184.216.34";
    };
    expect((await ask(server, "POST", HOOKS, { url: "https://hook.example/" })).status).toBe(200);
  });

  const { webhook_lifetime: lives } = loadGolden<{
    webhook_lifetime: {
      when: "during" | "after";
      meanwhile: ("delete" | "delete all" | "create")[];
      registered: number;
      listed: number;
      delivered: string[];
    }[];
  }>("reports_golden.json");

  it("replays every row", () => expect(lives).toHaveLength(6));

  it.each(lives)("comes with that of its session: $when $meanwhile", async (row) => {
    const { server } = await build();
    const steps = {
      delete: ["DELETE", "/api/sessions/s1"],
      "delete all": ["DELETE", "/api/sessions", { filter: {} }],
      create: ["POST", "/api/sessions", { session_id: "s1", connector_type: "shell", auto_start: false }],
    } as const;
    const happen = async () => {
      for (const step of row.meanwhile) {
        const [method, path, body] = steps[step];
        expect((await ask(server, method, path, body, ADMIN)).status, step).toBe(200);
      }
    };
    // For what happens meanwhile, a name that takes time to look up. Nothing is sent there.
    lookup = async () => {
      await happen();
      return "93.184.216.34";
    };
    const target = row.when === "during" ? "https://hook.example/in" : url;
    const { status, body } = await ask(server, "POST", HOOKS, { url: target, event_types: ["snapshot"] });
    expect(status).toBe(row.registered);
    if (status === 404) {
      expect(body).toEqual({ detail: "unknown session: s1" });
    }
    if (row.when === "after") {
      await happen();
    }
    const { webhooks = [] } = (await ask(server, "GET", HOOKS)).body;
    expect(webhooks).toHaveLength(row.listed);
    await show(await connected(server), "the next user's");
    if (row.delivered.length === 0) {
      await aWhile();
    }
    expect(await delivered(row.delivered.length)).toEqual(row.delivered);
  });
});
