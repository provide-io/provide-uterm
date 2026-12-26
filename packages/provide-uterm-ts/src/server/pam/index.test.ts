//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Logins of this machine, from the line that PAM writes to the session and back. */

import { existsSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { clearEgressCache, dialTcp } from "../../egress/index.ts";
import { CHANNEL_STDOUT } from "../../pty/capture.ts";
import { buildWebhookSignature } from "../../serverauth/index.ts";
import { captureFrame, produce, socketFolder } from "../../testing/capture-peer.ts";
import { type Answer, OutboundWire } from "../../testing/outbound-wire.ts";
import { notify } from "../../testing/pam-login.ts";
import { recording } from "../../testing/recording-logger.ts";
import { ask, NOW, serve } from "../../testing/served.ts";
import { ANSWER, tunnelServer } from "../../testing/tunnel-server.ts";
import { CHANNEL_DATA } from "../../tunnel/index.ts";
import type { BootstrappedServer } from "../bootstrap.ts";

/** When each process that runs began. */
const began = vi.hoisted(() => new Map<number, number>());
vi.mock("../../capturestate/login-process.ts", () => ({
  startTicksOf: (pid: number) => began.get(pid),
  isLoginAlive: (id: string) => {
    const [pid, ticks] = id.split("-").slice(-2).map(Number);
    return began.get(pid as number) === ticks;
  },
}));
// The records of these tests are not root's.
vi.mock("./adopt.ts", async (original) => ({
  ...(await original<typeof import("./adopt.ts")>()),
  trustedOwners: () => ({ directory: [process.getuid?.()], record: process.getuid?.() }),
}));

const ME = userInfo().username;
const SECRET = "hook-secret"; // pragma: allowlist secret

const wire = new OutboundWire(["owner.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());

let home: string;
const log = recording();
const events = (name: string) => log.events(name);
beforeEach(() => {
  home = socketFolder();
  began.clear();
  began.set(7, 88);
  log.lines.length = 0;
  wire.reset();
  clearEgressCache();
});

const notifySocket = () => join(home, "n.sock");
const captureSocket = (pid = 7) => join(home, `uterm-cap-${pid}.sock`);
const login = (changes: object = {}) => ({ event: "open", username: "ada", tty: "pts/3", pid: 7, ...changes });
const captured = (changes: { pid?: number } & Record<string, unknown> = {}) =>
  login({ mode: "capture", capture_socket: captureSocket(changes.pid), ...changes });
const ID = "pam-ada-capture-7-88";

/** A server that listens for logins, up. */
async function up(pam: object = {}, document: object = {}, port?: number): Promise<BootstrappedServer> {
  const dial =
    port === undefined
      ? wire.dialler(true)
      : (_address: string, _port: number, timeoutS: number) => dialTcp("127.0.0.1", port, timeoutS);
  const server = serve(
    [],
    { pam: { notify_socket: notifySocket(), mode: "capture", ...pam }, ...document },
    { logger: log.logger, outbound: { resolve: async () => ["192.0.2.1"], dial, ca: wire.ca } },
  );
  const stop = await server.app.start();
  let isUp = true;
  downs.set(server, async () => {
    if (isUp) {
      isUp = false;
      await server.runtimes.stopAll();
      await stop();
    }
  });
  onTestFinished(downs.get(server) as () => Promise<void>);
  return server;
}
const downs = new WeakMap<BootstrappedServer, () => Promise<void>>();
const down = (server: BootstrappedServer) => downs.get(server)?.();

/** What a server says of a session. */
const session = async (server: BootstrappedServer, id = ID) => (await ask(server, "GET", `/api/sessions/${id}`)).body;
const told = (name: string, count = 1) => vi.waitFor(() => expect(events(name)).toHaveLength(count), 5000);

describe("a captured login", () => {
  it("is a session that shows its terminal for as long as it lasts", async () => {
    const server = await up({ tenant_id: "acme" });
    await notify(notifySocket(), captured());
    await told("pam_session_created");
    // It is told of before its connector runs.
    await vi.waitFor(async () => expect(await session(server)).toMatchObject({ lifecycle_state: "running" }));
    expect(await session(server)).toMatchObject({
      session_id: ID,
      display_name: "ada (pts/3) [live]",
      connector_type: "pty_capture",
      input_mode: "hijack",
      lifecycle_state: "running",
      owner: "ada",
      tags: ["pam", "capture", "ada"],
      tenant_id: "acme",
      visibility: "operator",
    });
    expect(server.registry.definition(ID)).toMatchObject({
      ephemeral: false,
      auto_start: true,
      connector_config: { socket_path: captureSocket() },
    });
    await produce(captureSocket(), captureFrame(CHANNEL_STDOUT, "deck"));
    await vi.waitFor(async () => {
      const { body } = await ask(server, "GET", `/api/sessions/${ID}/snapshot?wait_ms=50`);
      expect(body.screen).toContain("deck");
    }, 5000);
    await notify(notifySocket(), captured({ event: "close" }));
    await told("pam_session_closed");
    expect((await ask(server, "GET", `/api/sessions/${ID}`)).status).toBe(404);
    expect(existsSync(captureSocket())).toBe(false);
    expect(events("pam_event").map(({ event, username, tty, pid, mode }) => [event, username, tty, pid, mode])).toEqual(
      [
        ["open", "ada", "pts/3", 7, "capture"],
        ["close", "ada", "pts/3", 7, "capture"],
      ],
    );
    expect(events("pam_integration_started")).toEqual([{ socket: notifySocket() }]);
  });

  it("without a terminal has that in its name, and nobody owns it if so configured", async () => {
    const server = await up({ capture_owner: "none" });
    await notify(notifySocket(), captured({ tty: "" }));
    await told("pam_session_created");
    expect(await session(server)).toMatchObject({ display_name: "ada (pam) [live]", owner: null, tenant_id: null });
  });

  it("is closed after it was opened, however soon", async () => {
    const server = await up();
    await notify(notifySocket(), captured(), captured({ event: "close" }));
    await told("pam_session_closed");
    expect(events("pam_session_created")).toHaveLength(1);
    expect(server.registry.definition(ID)).toBeUndefined();
  });

  it("has no session when its socket is not where sockets are, or there is one already", async () => {
    const server = await up();
    await notify(notifySocket(), captured({ capture_socket: "/tmp/elsewhere.sock" }));
    await told("pam_event");
    await notify(notifySocket(), captured(), captured());
    await told("pam_session_create_failed");
    expect(events("pam_session_created")).toHaveLength(1);
    expect(events("pam_session_create_failed")).toEqual([
      { session_id: ID, error: expect.stringContaining("already exists") },
    ]);
    expect(await session(server)).toMatchObject({ session_id: ID });
  });

  it("is a login like any other where nothing is captured", async () => {
    const server = await up({ mode: "notify" });
    await notify(notifySocket(), captured(), captured({ event: "close" }));
    await told("pam_session_closed");
    expect(events("pam_session_created")).toEqual([]);
    expect(server.registry.definition(ID)).toBeUndefined();
  });
});

describe("a login that opened while the server was down", () => {
  const record = (pid: number) =>
    writeFileSync(join(home, `uterm-cap-${pid}.login`), JSON.stringify(captured({ pid, start_ticks: pid * 10 + 18 })));

  it("is taken up, and closed by the same id", async () => {
    record(7);
    const server = await up();
    await vi.waitFor(async () =>
      expect(await session(server)).toMatchObject({ owner: "ada", lifecycle_state: "running" }),
    );
    // Its process is gone by the time PAM says so.
    began.clear();
    await notify(notifySocket(), captured({ event: "close" }));
    await told("pam_session_closed");
    expect(server.registry.definition(ID)).toBeUndefined();
  });

  it("is left as it was when it is there again", async () => {
    record(7);
    const kept = { session_persistence: { persist_capture: true, state_dir: join(home, "state") } };
    const first = await up({}, kept);
    await ask(first, "PATCH", `/api/sessions/${ID}`, { owner: "bob" });
    await down(first);
    log.lines.length = 0;
    const second = await up({}, kept);
    expect(await session(second)).toMatchObject({ owner: "bob" });
    expect(events("pam_session_create_failed")).toEqual([]);
    began.clear();
    await notify(notifySocket(), captured({ event: "close" }));
    await told("pam_session_closed");
    expect(second.registry.definition(ID)).toBeUndefined();
  });

  it("is nothing to a server that captures none", async () => {
    record(7);
    const server = await up({ mode: "notify" });
    expect(server.registry.size).toBe(0);
  });
});

describe("a shell beside a login", () => {
  const mine = (changes: object = {}) => login({ username: ME, ...changes });

  it("runs as the server's own account", async () => {
    const server = await up({ mode: "notify", auto_session: true, auto_session_command: "/bin/cat" });
    await notify(notifySocket(), mine());
    await told("pam_session_created");
    expect(await session(server, `pam-${ME}-3`)).toMatchObject({
      display_name: `${ME} (pts/3)`,
      connector_type: "pty",
      input_mode: "hijack",
      owner: null,
      tags: ["pam", "notify", ME],
    });
    expect(server.registry.definition(`pam-${ME}-3`)?.connector_config).toEqual({
      command: "/bin/cat",
      username: ME,
      inject: false,
    });
    expect(events("pam_auto_session_own_account_only")).toHaveLength(1);
  });

  it("is bash unless something else is configured", async () => {
    const server = await up({ mode: "notify", auto_session: true, auto_session_command: "" });
    await notify(notifySocket(), mine());
    await told("pam_session_created");
    expect(server.registry.definition(`pam-${ME}-3`)?.connector_config).toMatchObject({ command: "/bin/bash" });
  });

  it("is refused for any other account, and to nobody who did not ask for one", async () => {
    const server = await up({ mode: "notify", auto_session: true });
    await notify(notifySocket(), login());
    await told("pam_auto_session_refused");
    expect(events("pam_auto_session_refused")).toEqual([
      { username: "ada", reason: "this server runs a session as its own account and no other" },
    ]);
    await down(server);
    const other = await up({ mode: "notify", auto_session: false });
    await notify(notifySocket(), mine(), mine({ event: "close" }));
    await told("pam_session_closed");
    expect([server.registry.size, other.registry.size]).toEqual([0, 0]);
    expect(events("pam_auto_session_own_account_only")).toHaveLength(1);
  });
});

describe("the owner's service", () => {
  const HOOK = {
    capture_owner: "hook",
    capture_owner_hook_url: "https://owner.example/ask",
    capture_owner_hook_secret: SECRET,
  };
  const saying =
    (answer: object): Answer =>
    ({ body }) => {
      const text = JSON.stringify({ nonce: JSON.parse(body).nonce, ...answer });
      const signature = buildWebhookSignature(SECRET, Buffer.from(text), String(NOW));
      return { body: text, headers: { "X-Uterm-Signature": signature, "X-Uterm-Timestamp": String(NOW) } };
    };
  /** How often each thing was counted. */
  const counted = async (server: BootstrappedServer) => {
    const { metrics } = (await ask(server, "GET", "/api/metrics")).body;
    return ["success", "failed"].map((how) => metrics[`pam_capture_owner_hook_${how}_total`] ?? 0);
  };

  it("says whose a session is", async () => {
    wire.answer = saying({ owner: "ada@corp", visibility: "private" });
    const server = await up(HOOK);
    await notify(notifySocket(), captured());
    await told("pam_capture_owner_hook_resolved");
    expect(await session(server)).toMatchObject({ owner: "ada@corp", visibility: "private" });
    expect(wire.arrived.map(({ body }) => JSON.parse(body).adopted)).toEqual([false]);
    expect(await counted(server)).toEqual([1, 0]);
  });

  it("is told of a login that was taken up", async () => {
    writeFileSync(join(home, "uterm-cap-7.login"), JSON.stringify(captured({ start_ticks: 88 })));
    wire.answer = saying({ owner: "ada@corp" });
    await up(HOOK);
    await told("pam_capture_owner_hook_resolved");
    expect(JSON.parse(wire.arrived[0]?.body as string)).toMatchObject({ adopted: true, login: { start_ticks: 88 } });
  });

  it("may leave it without one, by its word or by its silence", async () => {
    wire.answer = saying({});
    const server = await up(HOOK);
    await notify(notifySocket(), captured());
    await vi.waitFor(() => expect(wire.arrived).toHaveLength(1));
    wire.answer = () => ({ status: 500 });
    began.set(8, 98);
    await notify(notifySocket(), captured({ pid: 8 }));
    await told("pam_capture_owner_hook_failed");
    expect(events("pam_capture_owner_hook_failed")).toEqual([
      { session_id: "pam-ada-capture-8-98", reason: "status_500" },
    ]);
    expect([(await session(server)).owner, (await session(server, "pam-ada-capture-8-98")).owner]).toEqual([
      null,
      null,
    ]);
    expect(events("pam_capture_owner_hook_resolved")).toEqual([]);
    expect(await counted(server)).toEqual([0, 1]);
  });

  it("is too late for a login that has ended", async () => {
    const server = await up(HOOK);
    wire.answer = (arrived) => {
      // It ends while the service thinks.
      void ask(server, "DELETE", `/api/sessions/${ID}`);
      return saying({ owner: "ada@corp" })(arrived);
    };
    await notify(notifySocket(), captured());
    await told("pam_capture_owner_hook_failed");
    expect(events("pam_capture_owner_hook_failed")).toEqual([
      { session_id: ID, reason: `not_changed unknown session: ${ID}` },
    ]);
  });

  it("holds up neither the login nor the end of the server", async () => {
    const server = await up({ ...HOOK, capture_owner_hook_timeout_s: 5 });
    wire.answer = () => ({ status: 200, headers: { "Content-Length": "10" }, body: "" });
    await notify(notifySocket(), captured());
    await told("pam_session_created");
    await vi.waitFor(() => expect(wire.arrived).toHaveLength(1));
    const from = performance.now();
    await down(server);
    expect(performance.now() - from).toBeLessThan(3000);
    expect(events("pam_capture_owner_hook_failed")).toHaveLength(1);
  });
});

describe("a relay", () => {
  const RELAY = { relay_url: "http://127.0.0.1", relay_token: "relay-token" };
  const MADE = { body: { ...ANSWER, ws_endpoint: "ws://relay.example/tunnel/t1" } };
  const asked = (other: Awaited<ReturnType<typeof tunnelServer>>) =>
    other.asked.map(({ path, body }) => [path, body.event ?? body.session_id]);
  const portOf = (url: string) => Number(new URL(url).port);

  it("is told of a login and shown its terminal, which cannot be typed into", async () => {
    const other = await tunnelServer(MADE);
    const server = await up(RELAY, {}, portOf(other.url));
    const typed = vi.spyOn(server.hub, "sendWorker");
    await notify(notifySocket(), captured());
    const { ws, text, say } = await other.tunnel();
    await vi.waitFor(() => expect(server.hub.registry.get(ID)?.browsers.size).toBe(1));
    say(CHANNEL_DATA, "rm -rf /");
    await produce(captureSocket(), captureFrame(CHANNEL_STDOUT, "deck"));
    await vi.waitFor(() => expect(text(CHANNEL_DATA)).toContain("deck"), 5000);
    expect(typed.mock.calls.filter(([, { type }]) => type === "input")).toEqual([]);
    const closed = new Promise((resolve) => ws.once("close", resolve));
    await notify(notifySocket(), captured({ event: "close" }));
    await closed;
    await vi.waitFor(() =>
      expect(asked(other)).toEqual([
        ["/api/pam-events", "open"],
        ["/api/tunnels", ID],
        ["/api/pam-events", "close"],
      ]),
    );
    expect(other.asked[1]?.body.display_name).toBe("ada (pts/3)");
  });

  it("types into the shell beside a login", async () => {
    const other = await tunnelServer(MADE);
    const server = await up(
      { ...RELAY, mode: "notify", auto_session: true, auto_session_command: "/bin/cat" },
      {},
      portOf(other.url),
    );
    await notify(notifySocket(), login({ username: ME }));
    const { text, say } = await other.tunnel();
    const id = `pam-${ME}-3`;
    await vi.waitFor(async () => {
      expect(await session(server, id)).toMatchObject({ lifecycle_state: "running" });
      expect(server.hub.registry.get(id)?.browsers.size).toBe(1);
    });
    say(CHANNEL_DATA, "meow\r");
    await vi.waitFor(() => expect(text(CHANNEL_DATA)).toContain("meow"), 5000);
  });

  it("is told of a login without a session, and asked for no tunnel", async () => {
    const other = await tunnelServer(MADE);
    await up({ ...RELAY, mode: "notify" }, {}, portOf(other.url));
    await notify(notifySocket(), login(), login({ event: "close" }));
    await vi.waitFor(() => expect(other.asked).toHaveLength(2));
    expect(asked(other).map(([, what]) => what)).toEqual(["open", "close"]);
  });

  it.each([[{ relay_url: "http://127.0.0.1" }], [{ relay_token: "relay-token" }]])(
    "is none without the one or the other: %j",
    async (half) => {
      const other = await tunnelServer(MADE);
      const server = await up(half, {}, portOf(other.url));
      await notify(notifySocket(), captured(), captured({ event: "close" }));
      await told("pam_session_closed");
      await down(server);
      expect(other.asked).toEqual([]);
    },
  );

  it("that makes no tunnel leaves the session as it is", async () => {
    const other = await tunnelServer({ status: 500, body: {} });
    const server = await up(RELAY, {}, portOf(other.url));
    await notify(notifySocket(), captured());
    await told("pam_tunnel_start_failed");
    expect(events("pam_tunnel_start_failed")).toEqual([{ session_id: ID, error: expect.stringContaining("HTTP 500") }]);
    expect(await session(server)).toMatchObject({ lifecycle_state: "running" });
  });

  it("does not keep the tunnel of a login that closed while it was made", async () => {
    const other = await tunnelServer(MADE);
    const server = await up(RELAY, {}, portOf(other.url));
    await notify(notifySocket(), captured(), captured({ event: "close" }));
    const { ws } = await other.tunnel();
    await vi.waitFor(() => expect(ws.readyState).toBe(ws.CLOSED));
    await vi.waitFor(() => expect(asked(other).at(-1)).toEqual(["/api/pam-events", "close"]));
    expect(server.registry.definition(ID)).toBeUndefined();
    expect(server.hub.registry.get(ID)).toBeUndefined();
  });

  it("is let go when the server ends", async () => {
    const other = await tunnelServer(MADE);
    const server = await up(RELAY, {}, portOf(other.url));
    await notify(notifySocket(), captured());
    const { ws } = await other.tunnel();
    await vi.waitFor(() => expect(server.hub.registry.get(ID)?.browsers.size).toBe(1));
    await down(server);
    await vi.waitFor(() => expect(ws.readyState).toBe(ws.CLOSED));
  });
});

describe("a server that cannot listen", () => {
  it("says so, and serves everything else", async () => {
    writeFileSync(notifySocket(), "");
    const server = await up();
    expect(events("pam_integration_failed")).toEqual([
      { socket: notifySocket(), error: expect.stringContaining("EADDRINUSE") },
    ]);
    expect((await ask(server, "GET", "/api/sessions")).status).toBe(200);
  });

  it("is not one that was not told where", async () => {
    await up({ notify_socket: null });
    expect(log.lines.filter(({ event }) => String(event).startsWith("pam_"))).toEqual([]);
  });
});
