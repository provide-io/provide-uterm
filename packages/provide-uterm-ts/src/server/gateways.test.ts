//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the corpus of the login does not reach: budgets, faults, the clock, the page and the wire. */

import { mkdtempSync, rmSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { type SshKeyRecord, transact } from "../controlplane/index.ts";
import type { GatewayPass } from "../sshlogin/index.ts";
import { type LogRecord, setLogSink } from "../telemetry/index.ts";
import { FINGERPRINT, KEY_LINES, serveGateways, testGateway } from "../testing/gateway.ts";
import { must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, converse, NOW } from "../testing/served.ts";
import { as, built } from "../testing/sharing.ts";
import { type FakeSocket, settled } from "../testing/socket-harness.ts";
import { gatewayPrincipal, KnockRefusedError, LOOKUPS_PER_S } from "./gateway-login.ts";
import { gatewayLoginsOf } from "./gateways.ts";
import { serveApp } from "./node-http.ts";

const ALICE = as("alice", "operator");
const ROOT = as("root", "admin");
const KEY = { public_key: KEY_LINES[0], name: "laptop" };

afterEach(() => {
  vi.useRealTimers();
});

describe("a gateway", () => {
  it("asks so often a second and no more, whatever it asks", async () => {
    const [office, branch] = [testGateway(), testGateway("branch")];
    vi.useFakeTimers({ toFake: ["performance"] });
    const server = serveGateways([office, branch]);
    const known = async (gateway = office) =>
      (await ask(server, "POST", "/api/gateway/key", undefined, gateway.pass("key"))).status;
    for (let count = 0; count < LOOKUPS_PER_S; count += 1) {
      expect(await known()).toBe(200);
    }
    const { status, body } = await ask(server, "POST", "/api/gateway/key", undefined, office.pass("key"));
    expect([status, body]).toEqual([429, { detail: "too many requests" }]);
    const pass = office.pass("open", { sessionId: "s1" });
    const upgrade = new Request("http://127.0.0.1/ws/browser/s1/term", { headers: pass });
    const refused = (await server.app.upgrade(upgrade)) as Response;
    expect([refused.status, refused.headers.get("www-authenticate")]).toEqual([429, null]);
    expect([server.metrics.get("auth_failures_http_total"), server.metrics.get("auth_failures_ws_total")]).toEqual([
      1, 1,
    ]);
    expect(await known(branch)).toBe(200);
  });

  it("is challenged like anybody else when its pass opens no socket", async () => {
    const { logger, events } = recording();
    const server = serveGateways([testGateway()], {}, { logger });
    const upgrade = new Request("http://127.0.0.1/ws/browser/s1/term", { headers: testGateway().pass("open") });
    const refused = (await server.app.upgrade(upgrade)) as Response;
    expect([refused.status, refused.headers.get("www-authenticate")]).toEqual([401, "Bearer"]);
    expect(events("gateway_login_refused")).toEqual([{ status: 401, surface: "ws" }]);
  });

  it("is told of no challenge when it asks and does not connect", async () => {
    const { logger, events } = recording();
    const server = serveGateways([testGateway()], {}, { logger });
    const url = "http://127.0.0.1/api/gateway/sessions";
    const refused = await server.app.handle(new Request(url, { headers: testGateway().pass("sessions") }));
    expect([refused.status, refused.headers.get("www-authenticate")]).toEqual([401, null]);
    expect(events("gateway_login_refused")).toEqual([{ status: 401, surface: "http" }]);
    expect(events("audit_event").map((event) => event.source_ip)).toEqual([""]);
  });

  it("is refused in the log of the sign-ins when no other is given", async () => {
    const lines: LogRecord[] = [];
    onTestFinished(setLogSink((line) => void lines.push(line)));
    const headers = testGateway().pass("sessions");
    await serveGateways([testGateway()]).app.handle(new Request("http://127.0.0.1/api/gateway/sessions", { headers }));
    expect(lines.filter(({ msg }) => msg === "gateway_login_refused").map(({ name }) => name)).toEqual([
      "provide.uterm.server.auth",
    ]);
  });

  it("is refused by an error that says how", () => {
    expect(new KnockRefusedError(429)).toMatchObject({ status: 429, message: "refused with 429" });
  });

  it("brings a person with all that their role may do, and none of one session alone", () => {
    const record = { fingerprint: FINGERPRINT, subjectId: "alice", tenantId: "red" } as SshKeyRecord;
    expect(gatewayPrincipal({ said: { gateway: "office" } as GatewayPass, record, role: "viewer" })).toEqual({
      subject_id: "alice",
      tenant_id: "red",
      roles: new Set(["viewer"]),
      scopes: new Set(["*"]),
      claims: { gateway: "office", ssh_key: FINGERPRINT },
      admin_session_scope: null,
      gateway: "office",
    });
  });

  it("opens no other socket than a terminal", async () => {
    const { logger, events } = recording();
    const office = testGateway();
    const server = serveGateways([office], {}, { logger });
    for (const path of ["/ws/worker/s1/term", "/tunnel/s1", "/ws/browser/s1/term/x"]) {
      expect(await converse(server, path, office.pass("open", { sessionId: "s1" }))).toBe(401);
    }
    const reasons = events("audit_event").map(({ action, detail }) => [action, detail]);
    expect(reasons).toEqual(Array(3).fill(["gateway.refused", { reason: "no_door" }]));
  });

  it("is judged before the tests' own way in", async () => {
    const office = testGateway();
    const server = serveGateways([office], {}, { testMode: true });
    expect(await converse(server, "/ws/browser/s1/term", office.pass("open", { sessionId: "s1" }))).toBe(401);
  });

  it("is told of no fault of this server but that there is one", async () => {
    const office = testGateway();
    const { server, app } = built(() => serveGateways([office]));
    vi.spyOn(app.controlPlane, "begin").mockRejectedValue(new Error("disk full"));
    const running = await serveApp(server.app);
    onTestFinished(() => running.close());
    const answer = await fetch(`${running.baseUrl}/api/gateway/key`, { method: "POST", headers: office.pass("key") });
    expect([answer.status, await answer.json()]).toEqual([500, { detail: "Internal Server Error" }]);
  });

  it("sends its pass alone, on the wire as well", async () => {
    const office = testGateway();
    const server = serveGateways([office]);
    const running = await serveApp(server.app);
    onTestFinished(() => running.close());
    const status = (authorization: string[]) =>
      new Promise<number | undefined>((resolve, reject) => {
        const options = {
          method: "POST",
          headers: ["Host", "x", ...authorization.flatMap((one) => ["Authorization", one])],
        };
        const sent = request(`${running.baseUrl}/api/gateway/key`, options, (answer) => {
          answer.resume();
          resolve(answer.statusCode);
        });
        sent.on("error", reject);
        sent.end();
      });
    const pass = () => office.pass("key").authorization as string;
    expect(await status([pass()])).toBe(200);
    expect(await status([pass(), "Bearer whatever"])).toBe(401);
    expect(await status(["Bearer whatever", pass()])).toBe(401);
  });
});

describe("an open terminal", () => {
  it("is looked after for as long as the server runs, and let go of when it is left", async () => {
    let now = NOW;
    const office = testGateway();
    const { server, app } = built(() => serveGateways([office], {}, { now: () => now }));
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const stop = await server.app.start();
    const given = { subject: "deploy", role: "viewer", expires_in_s: 60 };
    await ask(server, "POST", "/api/ssh-keys", { ...KEY, ...given }, ROOT);
    const open = async () =>
      (await converse(server, "/ws/browser/s1/term", office.pass("open", { sessionId: "s1" }))) as FakeSocket;
    const [left, stays] = [await open(), await open()];
    await settled();
    await left.leave();
    const looked = vi.spyOn(app.controlPlane, "begin");
    now += 60;
    vi.advanceTimersByTime(499);
    expect(looked).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    await vi.waitFor(() => expect(stays.closed).toEqual({ code: 4403, reason: "this SSH key has expired" }));
    expect(left.closed).toBeUndefined();
    await stays.leave();
    looked.mockClear();
    vi.advanceTimersByTime(5000);
    await settled();
    expect(looked).not.toHaveBeenCalled();
    await stop();
  });

  it("ends when its key has become another one's, whatever they have in common", async () => {
    const office = testGateway();
    const { logger, events } = recording();
    const { server, app } = built(() => serveGateways([office], {}, { logger }));
    for (const change of [{ subjectId: "bob" }, { tenantId: "blue" }, { createdAt: NOW - 1 }]) {
      await ask(server, "POST", "/api/ssh-keys", KEY, ALICE);
      const pass = office.pass("open", { sessionId: "s1" });
      const socket = (await converse(server, "/ws/browser/s1/term", pass)) as FakeSocket;
      await settled();
      await transact(app.controlPlane, async ({ sshKeys }) => {
        const record = must(await sshKeys.getSshKey(FINGERPRINT), "the key");
        await sshKeys.deleteSshKey(FINGERPRINT);
        await sshKeys.addSshKey({ ...record, ...change });
      });
      await gatewayLoginsOf(app)?.recheck();
      expect(socket.closed).toEqual({ code: 4403, reason: "this SSH key was removed" });
      await socket.leave();
      await transact(app.controlPlane, ({ sshKeys }) => sshKeys.deleteSshKey(FINGERPRINT));
    }
    const closed = events("audit_event").filter(({ action }) => action === "gateway.closed");
    expect(closed.map(({ source_ip }) => source_ip)).toEqual(["", "", ""]);
  });

  it("stays while its key cannot be looked up, but not for ever", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "performance"] });
    const office = testGateway();
    const log = recording();
    const { server, app } = built(() => serveGateways([office], {}, { logger: log.logger }));
    const stop = await server.app.start();
    await ask(server, "POST", "/api/ssh-keys", KEY, ALICE);
    const socket = (await converse(
      server,
      "/ws/browser/s1/term",
      office.pass("open", { sessionId: "s1" }),
    )) as FakeSocket;
    await settled();
    const error = new Error("disk is away");
    const looked = vi.spyOn(app.controlPlane, "begin").mockRejectedValue(error);
    const pass = async (seconds: number) => {
      for (let half = 0; half < seconds * 2; half += 1) {
        await vi.advanceTimersByTimeAsync(500);
      }
    };
    await pass(4);
    expect(looked).toHaveBeenCalledTimes(3);
    // One answer, and it is as patient as before.
    looked.mockRestore();
    await pass(4);
    vi.spyOn(app.controlPlane, "begin").mockRejectedValue(error);
    await pass(300);
    expect(socket.closed).toBeUndefined();
    await pass(1);
    expect(socket.closed).toEqual({ code: 4403, reason: "this SSH key cannot be checked at the moment" });
    const waits = log.events("gateway_recheck_failed");
    expect(waits.map(({ again_in_s }) => again_in_s)).toEqual([1, 2, 4, 1, 2, 4, 8, 16, 32, 60, 60, 60, 57, null]);
    expect(waits[0]?.error).toBe(error);
    await socket.leave();
    await stop();
  });

  it("is not opened where there is no such session, though the pass is good", async () => {
    const office = testGateway();
    const server = serveGateways([office]);
    await ask(server, "POST", "/api/ssh-keys", KEY, ALICE);
    const pass = office.pass("open", { sessionId: "nosuch" });
    const socket = (await converse(server, "/ws/browser/nosuch/term", pass)) as FakeSocket;
    await vi.waitFor(() => expect(socket.closed).toEqual({ code: 1008, reason: "insufficient privileges" }));
  });
});

describe("the keys", () => {
  it("do not follow whoever signs in when they cannot be found, whose request goes on", async () => {
    const { logger, events } = recording();
    const { server, app } = built(() => serveGateways([testGateway()], {}, { logger }));
    vi.spyOn(app.controlPlane, "begin").mockRejectedValue(new Error("disk full"));
    expect((await ask(server, "GET", "/api/sessions", undefined, ALICE)).status).toBe(200);
    expect(events("ssh_keys_sign_in_failed")).toEqual([{ error: new Error("disk full") }]);
    await expect(ask(server, "POST", "/api/ssh-keys", KEY, ALICE)).rejects.toThrow("disk full");
  });

  it("are looked after by nobody where there is no gateway", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const { logger, lines } = recording();
    const server = serveGateways([], {}, { logger });
    const stop = await server.app.start();
    lines.length = 0;
    vi.advanceTimersByTime(5000);
    await settled();
    expect((await ask(server, "GET", "/api/sessions", undefined, ALICE)).status).toBe(200);
    expect(lines.filter(({ level }) => level === "error" || level === "warn")).toEqual([]);
    await stop();
  });

  it("are listed for one question that can be answered with yes or no", async () => {
    const server = serveGateways([testGateway()]);
    await ask(server, "POST", "/api/ssh-keys", KEY, ALICE);
    const found = async (query: string) => (await ask(server, "GET", `/api/ssh-keys${query}`, undefined, ROOT)).body;
    expect(await found("?all=no")).toEqual([]);
    expect(await found("?all=no&all=YES")).toHaveLength(1);
    expect((await ask(server, "GET", "/api/ssh-keys?all=maybe", undefined, ROOT)).status).toBe(422);
    expect(await found("?all=maybe")).toEqual({
      detail: [
        {
          type: "bool_parsing",
          loc: ["query", "all"],
          msg: "Input should be a valid boolean, unable to interpret input",
          input: "maybe",
        },
      ],
    });
  });

  it("are added by an object, and removed by a fingerprint however its slashes are written", async () => {
    const server = serveGateways([testGateway()]);
    const { status, body } = await ask(server, "POST", "/api/ssh-keys", "[]", ALICE);
    expect([status, body]).toEqual([422, { detail: "request body must be a JSON object" }]);
    for (const path of [FINGERPRINT, encodeURIComponent(FINGERPRINT)]) {
      await ask(server, "POST", "/api/ssh-keys", KEY, ALICE);
      const { status, body } = await ask(server, "DELETE", `/api/ssh-keys/${path}`, undefined, ALICE);
      expect([status, body]).toEqual([200, { ok: true, fingerprint: FINGERPRINT }]);
    }
  });

  it("are there after a restart when the control plane is", async () => {
    const directory = mkdtempSync(join(tmpdir(), "uterm-ssh-keys-"));
    onTestFinished(() => rmSync(directory, { recursive: true }));
    const plane = { backend: "sqlite", database_url: join(directory, "cp.db") };
    const office = testGateway();
    for (const method of ["POST", "GET"]) {
      const server = serveGateways([office], { control_plane: plane });
      const stop = await server.app.start();
      const { body } = await ask(server, method, "/api/ssh-keys", method === "POST" ? KEY : undefined, ALICE);
      expect(must([body].flat()[0], "a key").fingerprint).toBe(FINGERPRINT);
      const { body: kept } = await ask(server, "GET", "/api/durability/capabilities", undefined, ALICE);
      expect(kept.durable_state).toEqual(["resume_tokens", "ssh_keys"]);
      expect(kept.process_local_state).not.toContain("ssh_keys");
      await stop();
    }
    const { body } = await ask(serveGateways([office]), "GET", "/api/durability/capabilities", undefined, ALICE);
    expect(body.durable_state).toEqual([]);
    expect(body.process_local_state).toContain("ssh_keys");
    expect(body.notes[0]).toBe("SQLite mode persists only the resume-token store and the registered SSH keys.");
  });
});

describe("the page of the keys", () => {
  const page = async (ui: Record<string, string>, path: string, headers: Record<string, string> = ALICE) => {
    const server = serveGateways([testGateway()], { ui });
    return server.app.handle(new Request(`http://127.0.0.1${path}`, { headers }));
  };

  it("is for whoever signed in, and is nothing that a page of a session is", async () => {
    expect((await page({}, "/app/ssh-keys", {})).status).toBe(401);
    const answer = await page({}, "/app/ssh-keys");
    expect(answer.status).toBe(200);
    expect(answer.headers.getSetCookie().join("\n")).toContain("uterm_surface=operator;");
    expect(await answer.text()).toContain('"page_kind": "ssh-keys"');
  });

  it("is one that the dashboard leads to", async () => {
    expect(await (await page({}, "/app/")).text()).toContain('"assets_path": "/_terminal", "ssh_keys": true}');
  });

  it.each([
    ["/app", undefined],
    ["/terminals", "../terminals/ssh-keys"],
    ["/", "../ssh-keys"],
  ])("is where the pages are, and led to from where a gateway says it is: %s", async (path, location) => {
    const prefix = path === "/" ? "" : path;
    expect((await page({ app_path: path }, `${prefix}/ssh-keys`)).status).toBe(200);
    const led = await page({ app_path: path }, "/app/ssh-keys");
    expect([led.status, led.headers.get("location") ?? undefined]).toEqual([location ? 307 : 200, location]);
  });
});
