//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Every setting the table calls applied makes a server behave differently.
 *
 * Each row starts one server without the setting and one with it, asks both
 * the same question, and says what each answers. A setting that nothing reads
 * answers the same twice, whatever the table claims.
 */

import { existsSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { text } from "node:stream/consumers";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { registerConnector, type SessionConnector } from "../connectors/index.ts";
import { encodeTerminalData } from "../control-channel/index.ts";
import { encodeJwt } from "../serverauth/index.ts";
import { deepMerge, SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { noopLogger } from "../telemetry/index.ts";
import { authProbes, idpAnswer } from "../testing/auth-setting-probes.ts";
import { must } from "../testing/golden.ts";
import { governanceAnswer, governanceProbes } from "../testing/governance-setting-probes.ts";
import { Issuer } from "../testing/issuer.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { ask } from "../testing/served.ts";
import { FakeSocket, settled } from "../testing/socket-harness.ts";
import { tunnelProbes } from "../testing/tunnel-setting-probes.ts";
import { type BootstrappedServer, bootstrapServer } from "./bootstrap.ts";
import { EPHEMERAL_GRACE_MS } from "./session-lifecycle.ts";
import { SETTING_SUPPORT } from "./setting-support-table.ts";

type Document = Record<string, unknown>;
type Question = (server: BootstrappedServer) => unknown;

/** One setting, and what a server answers without it and with it. */
interface Probe {
  /** What both servers are given. */
  given?: Document;
  /** What only the second one is. */
  set: Document;
  ask: Question;
  answers: readonly [unknown, unknown];
}

const BASE = "http://127.0.0.1:0";
const OTHER = "another-test-secret-32-byte-minimum-key"; // pragma: allowlist secret
const JWT = { auth: JWT_AUTH };
const HIJACKED = { sessions: [{ session_id: "one", input_mode: "hijack" }] };
const RECORDED = { recording: { enabled_by_default: true, store_type: "memory", flush_batch_size: 1 } };
const REFUSED = "refused";

/** What a server is given, over what every one here is. */
const over = (...documents: Document[]): Document => documents.reduce((whole, one) => deepMerge(whole, one), {});

/** What every token here says unless it says otherwise. */
function usual() {
  const now = Math.trunc(Date.now() / 1000);
  return { sub: "alice", iss: "provide-uterm", aud: "provide-uterm-server", iat: now - 60, exp: now + 60 };
}

/** The status `path` answers a caller with these claims, or the server's own token. */
async function status(server: BootstrappedServer, claims: Document | undefined, path = "/api/sessions/one") {
  const token = claims === undefined ? server.token : encodeJwt({ ...usual(), ...claims }, JWT_SECRET);
  const headers = { authorization: `Bearer ${token}` };
  return (await server.app.handle(new Request(`${BASE}${path}`, { headers }))).status;
}
const asking =
  (claims: Document, path?: string): Question =>
  (server) =>
    status(server, claims, path);

const header =
  (name: string): Question =>
  async (server) =>
    (await server.app.handle(new Request(`${BASE}/healthz`))).headers.get(name);

/** What a session is reported as, once it had its chance to start. */
const reported =
  (field: string, sessionId = "one"): Question =>
  async (server) => {
    await server.runtimes.startAutoStart();
    return (server.registry.status(sessionId) as unknown as Document | undefined)?.[field];
  };

/** What a running session's recording holds, `typed` having been typed into it `waitMs` ago. */
const recorded =
  (of: (events: string[], text: string) => unknown, typed = "ls\r", waitMs = 0): Question =>
  async ({ hub, runtimes }) => {
    await runtimes.startAutoStart();
    await hub.registry.get("one")?.workerWs?.sendText(encodeTerminalData(typed));
    await new Promise((resolve) => setTimeout(resolve, waitMs));
    const entries = await runtimes.recordingStore.getEntries("one");
    return of(
      entries.map(({ event }) => String(event)),
      JSON.stringify(entries),
    );
  };

/** Make one more session. */
const create = (server: Parameters<Question>[0]) =>
  ask(server, "POST", "/api/sessions", { session_id: "more" }, { Authorization: `Bearer ${server.token}` });

/** Whether there is an audit chain in this file once something was done. */
const audited =
  (file: string): Question =>
  async (server) => {
    const stop = await server.app.start();
    await create(server);
    await stop();
    return existsSync(join(directories[0], file));
  };

/** What the policy says about a command. */
const policy: Question = async ({ hub }) => {
  const context = { workerId: "one", clientId: "a", role: "admin", action: "input", metadata: {} };
  return (await hub.inputPolicy?.interceptInput("ls", context))?.action;
};

/** The status of the second of two of the same request to a lease. */
const second =
  (verb: "acquire" | "send"): Question =>
  async (server) => {
    await server.runtimes.startAutoStart();
    const call = async (path: string, body: Document) =>
      server.app.handle(
        new Request(`${BASE}/worker/one/hijack/${path}`, {
          method: "POST",
          headers: { authorization: `Bearer ${server.token}`, "content-type": "application/json" },
          body: JSON.stringify(body),
        }),
      );
    const lease = await call("acquire", { owner: "alice" });
    const { hijack_id: id } = (await lease.json()) as { hijack_id: string };
    const again = () => (verb === "acquire" ? call("acquire", { owner: "alice" }) : call(`${id}/send`, { keys: "x" }));
    const first = verb === "acquire" ? lease : await again();
    expect(first.status).toBe(200);
    return (await again()).status === 429;
  };

const tokenFor = (server: BootstrappedServer, sub: string, roles = ["admin"]): string => {
  const now = Math.trunc(Date.now() / 1000);
  const claims = {
    sub,
    roles,
    tenant_id: "acme",
    iss: "provide-uterm",
    aud: "provide-uterm-server",
    iat: now,
    exp: now + 60,
  };
  return encodeJwt(claims, server.auth.jwt_public_key_pem as string);
};
const bearer = (server: BootstrappedServer, sub = "alice", roles?: string[]) => ({
  authorization: `Bearer ${tokenFor(server, sub, roles)}`,
});

/** What `part` finds in the page at `path`, with the cookies it sets. */
const page = (path: string, part: RegExp) => async (server: BootstrappedServer) => {
  const answer = await server.app.handle(new Request(`${BASE}${path}`, { headers: bearer(server) }));
  return part.exec([...answer.headers.getSetCookie(), await answer.text()].join("\n"))?.[1];
};

/** Connect to the session as a worker or a browser, and stay until the test is over. */
async function connect(server: BootstrappedServer, as: "worker" | "browser", headers: Record<string, string>) {
  const opened = await server.app.upgrade(new Request(`${BASE}/ws/${as}/one/term`, { headers }));
  if (opened instanceof Response) {
    return { status: opened.status, socket: undefined };
  }
  const socket = new FakeSocket().serve(opened);
  sockets.push(socket);
  await settled();
  return { status: 101, socket };
}
const sockets: FakeSocket[] = [];

const directories = [0, 1].map(() => mkdtempSync(join(tmpdir(), "uterm-setting-"))) as [string, string];
let engine: Server;
const issuer = new Issuer();
let engineUrl: string;
/** The settings the last telnet session was built with. */
let built: Document = {};
beforeAll(async () => {
  engine = createServer(async (request, response) => {
    const path = request.url as string;
    const question = await text(request);
    if (path.endsWith("/slow")) {
      await new Promise((resolve) => setTimeout(resolve, 250));
    }
    if (path === "/jwks") {
      response.end(issuer.keySet());
    } else if (path.startsWith("/idp")) {
      const { status: code, headers, body } = idpAnswer(path, question);
      response.writeHead(code, headers).end(body);
    } else if (path.startsWith("/governance")) {
      const { headers, body } = governanceAnswer(path, question, request.headers);
      response.writeHead(200, headers).end(body);
    } else {
      response.end('{"action": "allow"}');
    }
  });
  engine.on("connect", (_request, socket) => {
    proxied = true;
    socket.end("HTTP/1.1 502 no\r\n\r\n");
  });
  await new Promise<void>((resolve) => engine.listen(0, "127.0.0.1", resolve));
  engineUrl = `http://127.0.0.1:${(engine.address() as AddressInfo).port}`;
});
afterAll(() => {
  engine.closeAllConnections();
  engine.close();
  for (const directory of directories) {
    rmSync(directory, { recursive: true });
  }
});
let proxied = false;

const started: Question = () => "started";
const DEV_HEADERS = over(JWT, { server: { host: "0.0.0.0" }, security: { mode: "dev" } });
const headerProbe = (key: string, name: string, usual: string | RegExp): Probe => ({
  set: { security: { [key]: "changed" } },
  ask: header(name),
  answers: [typeof usual === "string" ? usual : expect.stringMatching(usual), "changed"],
});
/** One session with this beside its name. */
const session = (fields: Document): Document => ({ sessions: [{ session_id: "one", ...fields }] });

/** Built once the listeners are up: some rows name one. */
const PROBES: Readonly<Record<string, () => Probe>> = {
  ...tunnelProbes,
  ...governanceProbes(() => engineUrl),
  ...authProbes(
    () => engineUrl,
    issuer,
    (claims) => encodeJwt({ ...usual(), ...claims }, JWT_SECRET),
  ),
  "server.host": () => ({ set: { server: { host: "0.0.0.0" } }, ask: started, answers: ["started", REFUSED] }),
  "auth.mode": () => ({ set: JWT, ask: ({ token }) => token !== "", answers: [true, false] }),
  "auth.jwt_issuer": () => ({
    given: JWT,
    set: { auth: { jwt_issuer: "other" } },
    ask: asking({ roles: ["admin"] }, "/api/sessions"),
    answers: [200, 401],
  }),
  "auth.jwt_audience": () => ({
    given: JWT,
    set: { auth: { jwt_audience: "other" } },
    ask: asking({ roles: ["admin"] }, "/api/sessions"),
    answers: [200, 401],
  }),
  "auth.jwt_public_key_pem": () => ({
    given: JWT,
    set: { auth: { jwt_public_key_pem: OTHER } },
    ask: asking({ roles: ["admin"] }, "/api/sessions"),
    answers: [200, 401],
  }),
  "auth.jwt_algorithms": () => ({
    given: JWT,
    set: { auth: { jwt_algorithms: ["HS512"] } },
    ask: asking({ roles: ["admin"] }, "/api/sessions"),
    answers: [200, 401],
  }),
  "auth.clock_skew_seconds": () => ({
    given: JWT,
    set: { auth: { clock_skew_seconds: 0 } },
    ask: asking({ exp: Math.trunc(Date.now() / 1000) - 5 }, "/api/sessions"),
    answers: [200, 401],
  }),
  "auth.jwt_default_role": () => ({
    given: JWT,
    set: { auth: { jwt_default_role: "admin" } },
    ask: asking({}, "/api/approvals"),
    answers: [403, 200],
  }),
  "auth.jwt_roles_claim": () => ({
    given: JWT,
    set: { auth: { jwt_roles_claim: "groups" } },
    ask: asking({ groups: ["admin"] }, "/api/approvals"),
    answers: [403, 200],
  }),
  "auth.jwt_scopes_claim": () => ({
    given: over(JWT, session({ auto_start: false })),
    set: { auth: { jwt_scopes_claim: "permissions" } },
    ask: asking({ roles: ["admin"], permissions: "session.read" }, "/api/sessions/one/recording"),
    answers: [200, 403],
  }),
  "auth.token_cookie": () => ({
    given: JWT,
    set: { auth: { token_cookie: "elsewhere" } },
    ask: async (server) =>
      (await connect(server, "browser", { cookie: `uterm_token=${tokenFor(server, "alice")}` })).status,
    answers: [101, 401],
  }),
  "auth.worker_bearer_token": () => ({
    given: JWT,
    set: { auth: { worker_bearer_token: `${JWT_AUTH.worker_bearer_token}-2` } },
    ask: async (server) =>
      (await connect(server, "worker", { authorization: `Bearer ${JWT_AUTH.worker_bearer_token}` })).status,
    answers: [101, 401],
  }),
  "auth.allow_adhoc_browser_observers": () => ({
    given: JWT,
    set: { auth: { allow_adhoc_browser_observers: true } },
    ask: async (server) => {
      const { socket } = await connect(server, "browser", bearer(server, "vera", ["viewer"]));
      return socket?.closed?.code;
    },
    answers: [1008, undefined],
  }),
  "auth.require_jwt_in_production": () => ({
    given: over(JWT, { auth: { jwt_public_key_pem: "secret" } }),
    set: { auth: { require_jwt_in_production: true } },
    ask: started,
    answers: ["started", REFUSED],
  }),

  "audit.chain_enabled": () => ({
    given: { audit: { chain_file: join(directories[0], "off.jsonl") } },
    set: { audit: { chain_enabled: true } },
    ask: audited("off.jsonl"),
    answers: [false, true],
  }),
  "audit.chain_file": () => ({
    given: { audit: { chain_enabled: true, chain_file: join(directories[0], "here.jsonl") } },
    set: { audit: { chain_file: join(directories[0], "there.jsonl") } },
    ask: audited("there.jsonl"),
    answers: [false, true],
  }),

  "recording.enabled_by_default": () => ({
    given: over(session({}), { recording: { store_type: "memory" } }),
    set: { recording: { enabled_by_default: true } },
    ask: reported("recording_enabled"),
    answers: [false, true],
  }),
  "recording.directory": () => ({
    given: over(session({}), { recording: { enabled_by_default: true, directory: directories[0] } }),
    set: { recording: { directory: directories[1] } },
    ask: async ({ runtimes }) => {
      await runtimes.startAutoStart();
      await runtimes.stopAll();
      return readdirSync(directories[1]);
    },
    answers: [[], ["one.jsonl"]],
  }),
  "recording.store_type": () => ({
    set: { recording: { store_type: "memory" } },
    ask: ({ runtimes }) => runtimes.recordingStore.constructor.name,
    answers: ["LocalFileRecordingStore", "InMemoryRecordingStore"],
  }),
  "recording.max_bytes": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { max_bytes: 1 } },
    ask: recorded((events) => events.includes("send")),
    answers: [true, false],
  }),
  "recording.control_channel_mode": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { control_channel_mode: "wire" } },
    ask: recorded((events) =>
      events.some((event) => !["log_start", "runtime_started", "read", "send"].includes(event)),
    ),
    answers: [false, true],
  }),
  "recording.redact_sensitive": () => ({
    given: over(session({}), RECORDED),
    set: { recording: { redact_sensitive: false } },
    ask: recorded((_events, text) => text.includes("hunter2"), "password=hunter2\r"),
    answers: [false, true],
  }),
  "recording.flush_batch_size": () => ({
    given: over(session({}), RECORDED, { recording: { flush_batch_size: 100 } }),
    set: { recording: { flush_batch_size: 1 } },
    ask: recorded((events) => events.includes("send")),
    answers: [false, true],
  }),
  "recording.flush_interval_s": () => ({
    given: over(session({}), RECORDED, { recording: { flush_batch_size: 100 } }),
    set: { recording: { flush_interval_s: 0.02 } },
    ask: recorded((events) => events.includes("send"), "ls\r", 200),
    answers: [false, true],
  }),

  "security.mode": () => ({
    set: { security: { mode: "dev" } },
    ask: header("x-frame-options"),
    answers: ["DENY", null],
  }),
  "security.dev_mode_acknowledged": () => ({
    given: DEV_HEADERS,
    set: { security: { dev_mode_acknowledged: true } },
    ask: started,
    answers: [REFUSED, "started"],
  }),
  "security.csp": () => headerProbe("csp", "content-security-policy", /^default-src 'self'/),
  "security.hsts": () => headerProbe("hsts", "strict-transport-security", /^max-age=/),
  "security.x_frame_options": () => headerProbe("x_frame_options", "x-frame-options", "DENY"),
  "security.x_content_type_options": () => headerProbe("x_content_type_options", "x-content-type-options", "nosniff"),
  "security.referrer_policy": () => headerProbe("referrer_policy", "referrer-policy", /^strict-origin/),
  "security.permissions_policy": () => headerProbe("permissions_policy", "permissions-policy", /^camera=/),
  "security.block_private_connector_targets": () => ({
    given: session({ connector_type: "telnet" }),
    set: { security: { block_private_connector_targets: true } },
    ask: async ({ runtimes }) => {
      await runtimes.startAutoStart();
      return built.block_private_connector_targets;
    },
    answers: [false, true],
  }),
  "security.ushell_block_private_addresses": () => ({
    given: session({ connector_type: "ushell" }),
    set: { security: { ushell_block_private_addresses: true } },
    ask: async ({ runtimes }) => {
      await runtimes.startAutoStart();
      const shell = must(runtimes.connector("one"), "a shell");
      const line = "fetch http://127.0.0.1:1/\r\n";
      await shell.handleInput(line);
      const screen = async () => String((await shell.getSnapshot()).screen);
      await vi.waitFor(async () => expect(await screen()).toContain("error:"));
      return (await screen()).includes("the address is internal");
    },
    answers: [false, true],
  }),
  "security.egress_proxy_url": () => ({
    given: { governance: { policy_webhook_url: "https://policy.invalid/" } },
    set: { security: { egress_proxy_url: engineUrl } },
    ask: async (server) => {
      proxied = false;
      await policy(server);
      return proxied;
    },
    answers: [false, true],
  }),

  fanout_allow_unknown_members: () => ({
    given: JWT,
    set: { fanout_allow_unknown_members: true },
    ask: async (server) =>
      (await ask(server, "POST", "/api/fanout/groups", { worker_ids: ["ghost"] }, bearer(server))).status,
    answers: [400, 200],
  }),

  "server.title": () => ({
    given: JWT,
    set: { server: { title: "Elsewhere" } },
    ask: page("/app/", /<title>(.*?)</),
    answers: ["provide-uterm-server", "Elsewhere"],
  }),
  "auth.principal_cookie": () => ({
    given: JWT,
    set: { auth: { principal_cookie: "who" } },
    ask: page("/app/", /(\w+)=alice/),
    answers: ["uterm_principal", "who"],
  }),
  "auth.surface_cookie": () => ({
    given: JWT,
    set: { auth: { surface_cookie: "side" } },
    ask: page("/app/", /(\w+)=operator;/),
    answers: ["uterm_surface", "side"],
  }),
  "ui.app_path": () => ({
    given: JWT,
    set: { ui: { app_path: "/elsewhere" } },
    ask: page("/elsewhere/", /"app_path": "(.*?)"/),
    answers: [undefined, "/elsewhere"],
  }),
  "ui.assets_path": () => ({
    given: JWT,
    set: { ui: { assets_path: "/elsewhere" } },
    ask: page("/app/", /"assets_path": "(.*?)"/),
    answers: ["/_terminal", "/elsewhere"],
  }),
  "ui.xterm_cdn": () => ({
    given: JWT,
    set: { ui: { xterm_cdn: "/x" } },
    ask: page("/app/", /src='([^']*)\/lib\/xterm.js'/),
    answers: [expect.stringContaining("@xterm/xterm@"), "/x"],
  }),
  "ui.fitaddon_cdn": () => ({
    given: JWT,
    set: { ui: { fitaddon_cdn: "/x" } },
    ask: page("/app/", /src='([^']*)\/lib\/addon-fit.js'/),
    answers: [expect.stringContaining("@xterm/addon-fit@"), "/x"],
  }),
  "ui.fonts_cdn": () => ({
    given: JWT,
    set: { ui: { fonts_cdn: "/x" } },
    ask: page("/app/", /<link href='([^']*)' rel/),
    answers: [expect.stringContaining("family="), "/x"],
  }),
  "ui.xterm_cdn_integrity": () => ({
    given: JWT,
    set: { ui: { xterm_cdn_integrity: "sha384-x" } },
    ask: page("/app/", /xterm.js' integrity='(.*?)'/),
    answers: [undefined, "sha384-x"],
  }),
  "ui.fitaddon_cdn_integrity": () => ({
    given: JWT,
    set: { ui: { fitaddon_cdn_integrity: "sha384-x" } },
    ask: page("/app/", /addon-fit.js' integrity='(.*?)'/),
    answers: [undefined, "sha384-x"],
  }),

  graphical_targets: () => ({
    given: JWT,
    set: { graphical_targets: [{ target_id: "t", tenant_id: "acme", protocol: "memory" }] },
    ask: async (server) => (await ask(server, "GET", "/api/graphical-targets", undefined, bearer(server))).body.total,
    answers: [0, 1],
  }),

  "profiles.directory": () => ({
    given: { ...JWT, profiles: { directory: directories[0] } },
    set: { profiles: { directory: directories[1] } },
    ask: async (server) => {
      await ask(server, "POST", "/api/profiles", {}, bearer(server));
      return directories.map((path) => readdirSync(path).includes("profiles.json"));
    },
    // What the first one wrote stays.
    answers: [
      [true, false],
      [true, true],
    ],
  }),

  "webhooks.allow_loopback_destinations": () => ({
    given: { ...JWT, server: { host: "0.0.0.0" } },
    set: { webhooks: { allow_loopback_destinations: true } },
    ask: async (server) =>
      (await ask(server, "POST", "/api/sessions/provide-shell/webhooks", { url: engineUrl }, bearer(server))).status,
    answers: [422, 200],
  }),

  "governance.policy_webhook_url": () => ({
    set: { governance: { policy_webhook_url: engineUrl } },
    ask: policy,
    answers: [undefined, "allow"],
  }),
  "governance.policy_webhook_secret": () => ({
    given: { governance: { policy_webhook_url: engineUrl } },
    // The engine signs nothing.
    set: { governance: { policy_webhook_secret: JWT_SECRET } },
    ask: policy,
    answers: ["allow", "deny"],
  }),
  "governance.policy_webhook_timeout_s": () => ({
    given: { governance: { policy_webhook_url: `${engineUrl}/slow` } },
    set: { governance: { policy_webhook_timeout_s: 0.05 } },
    ask: policy,
    answers: ["allow", "deny"],
  }),

  "sessions.session_id": () => ({
    set: { sessions: [{ session_id: "two" }] },
    ask: ({ registry }) => registry.definitions().map(({ session_id }) => session_id),
    answers: [["provide-shell"], ["two"]],
  }),
  "sessions.display_name": () => ({
    given: session({}),
    set: session({ display_name: "First" }),
    ask: reported("display_name"),
    answers: ["one", "First"],
  }),
  "sessions.connector_type": () => ({
    given: session({}),
    set: session({ connector_type: "nothing-of-this-name" }),
    ask: reported("lifecycle_state"),
    answers: ["running", "stopped"],
  }),
  "sessions.connector_config": () => ({
    given: session({ connector_type: "telnet" }),
    set: session({ connector_type: "telnet", connector_config: { host: "h" } }),
    ask: async ({ runtimes }) => {
      await runtimes.startAutoStart();
      return built.host;
    },
    answers: [undefined, "h"],
  }),
  "sessions.input_mode": () => ({
    given: session({}),
    set: session({ input_mode: "hijack" }),
    ask: reported("input_mode"),
    answers: ["open", "hijack"],
  }),
  "sessions.auto_start": () => ({
    given: session({}),
    set: session({ auto_start: false }),
    ask: reported("connected"),
    answers: [true, false],
  }),
  "sessions.tags": () => ({
    given: session({}),
    set: session({ tags: ["a"] }),
    ask: reported("tags"),
    answers: [[], ["a"]],
  }),
  "sessions.recording_enabled": () => ({
    given: over(session({}), { recording: { store_type: "memory" } }),
    set: session({ recording_enabled: true }),
    ask: reported("recording_enabled"),
    answers: [false, true],
  }),
  "sessions.created_at": () => ({
    given: session({}),
    set: session({ created_at: new Date(0) }),
    ask: async (server) => (await reported("created_at")(server)) === "1970-01-01T00:00:00.000Z",
    answers: [false, true],
  }),
  "sessions.owner": () => ({
    given: over(JWT, session({ visibility: "private" })),
    set: session({ visibility: "private", owner: "alice" }),
    ask: asking({ roles: ["viewer"] }),
    answers: [403, 200],
  }),
  "sessions.ephemeral": () => ({
    given: session({ auto_start: false }),
    set: session({ auto_start: false, ephemeral: true }),
    ask: async ({ hub, registry }) => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      hub.browserLeft("one");
      await vi.advanceTimersByTimeAsync(EPHEMERAL_GRACE_MS);
      vi.useRealTimers();
      return registry.size;
    },
    answers: [1, 0],
  }),
  "sessions.visibility": () => ({
    given: over(JWT, session({})),
    set: session({ visibility: "private" }),
    ask: asking({ roles: ["viewer"] }),
    answers: [200, 403],
  }),

  rest_acquire_rate_limit_per_sec: () => ({
    given: HIJACKED,
    set: { rest_acquire_rate_limit_per_sec: 1 },
    ask: second("acquire"),
    answers: [false, true],
  }),
  rest_send_rate_limit_per_sec: () => ({
    given: HIJACKED,
    set: { rest_send_rate_limit_per_sec: 1 },
    ask: second("send"),
    answers: [false, true],
  }),
  max_workers: () => ({
    given: { sessions: [{ session_id: "one" }, { session_id: "two" }] },
    set: { max_workers: 1 },
    ask: async ({ hub, runtimes }) => {
      await runtimes.startAutoStart();
      return hub.registry.size;
    },
    answers: [2, 1],
  }),
  "server.port": () => ({
    set: { server: { port: 0 } },
    // What the program that serves it is given.
    ask: ({ listen }) => listen.port,
    answers: [(SERVER_CONFIG_DEFAULTS.server as { port: number }).port, 0],
  }),
  "server.max_sessions": () => ({
    given: session({ auto_start: false }),
    set: { server: { max_sessions: 1 } },
    ask: async (server) => (await create(server)).status,
    answers: [200, 409],
  }),
  "security.default_session_visibility": () => ({
    set: { security: { default_session_visibility: "private" } },
    ask: async (server) => (await create(server)).body.visibility,
    answers: ["public", "private"],
  }),
  "server.allowed_origins": () => ({
    set: { server: { allowed_origins: ["https://ui.example"] } },
    ask: async (server) =>
      (await connect(server, "browser", { ...bearer(server), origin: "https://ui.example", host: "here" })).status,
    answers: [403, 101],
  }),
  browser_rate_limit_per_sec: () => ({
    set: { browser_rate_limit_per_sec: 1 },
    ask: async (server) => {
      const { socket } = await connect(server, "browser", bearer(server));
      await socket?.type("a");
      await socket?.type("b");
      return socket?.of("error").map(({ message }) => message);
    },
    answers: [[], ["rate_limited"]],
  }),
  worker_frame_on_invalid: () => ({
    set: { worker_frame_on_invalid: "reject" },
    ask: async (server) => {
      const { worker_bearer_token: token } = server.auth as { worker_bearer_token: string };
      const { socket } = await connect(server, "worker", { authorization: `Bearer ${token}` });
      await socket?.say({ type: "snapshot", raw_tail: 7 });
      return socket?.closed?.code;
    },
    answers: [undefined, 1003],
  }),
  allow_stale_owner_role_resume: () => ({
    given: HIJACKED,
    set: { allow_stale_owner_role_resume: true },
    ask: async (server) => {
      await server.runtimes.startAutoStart();
      const joined = async () => (await connect(server, "browser", bearer(server))).socket as FakeSocket;
      const lost = await joined();
      await lost.say({ type: "hijack_request" });
      await lost.leave();
      await (await joined()).say({ type: "hijack_request" });
      const back = await joined();
      await back.say({ type: "resume", token: lost.of("hello")[0]?.resume_token });
      return back.of("hello").length;
    },
    answers: [1, 2],
  }),
  max_connections_per_principal: () => ({
    set: { max_connections_per_principal: 1 },
    ask: async ({ hub }) => {
      const browser = () => ({
        sendText: async () => {},
        sendBytes: async () => {},
        state: { utermPrincipal: { subjectId: "alice" } },
      });
      await hub.connections.registerBrowser("one", browser(), "viewer");
      return hub.connections.registerBrowser("one", browser(), "viewer").then(
        () => "attached",
        () => REFUSED,
      );
    },
    answers: ["attached", REFUSED],
  }),
};

/** A telnet session that goes nowhere, and tells what it was built with. */
function standInForTelnet(): void {
  registerConnector("telnet", (_id, _name, config) => {
    built = config;
    return {
      start: async () => {},
      stop: async () => {},
      isConnected: () => true,
      pollMessages: async () => [],
      getSnapshot: async () => ({ type: "snapshot", screen: "" }),
    } as unknown as SessionConnector;
  });
}

/** What a server started with `document` answers, or that none was. */
async function answerOf(document: Document, ask: Question): Promise<unknown> {
  let server: BootstrappedServer;
  try {
    server = bootstrapServer({ document, logger: noopLogger });
  } catch {
    return REFUSED;
  }
  standInForTelnet();
  try {
    return await ask(server);
  } finally {
    for (const socket of sockets.splice(0)) {
      await socket.leave();
    }
    await server.runtimes.stopAll();
  }
}

describe("a setting the table calls applied", () => {
  const names = Object.keys(SETTING_SUPPORT).filter((name) => SETTING_SUPPORT[name]?.handling === "applied");

  it("has a row here", () => {
    expect(Object.keys(PROBES).sort()).toEqual(names.sort());
  });

  it.each(names)("changes what a server does: %s", async (name) => {
    const { given = {}, set, ask, answers } = must(PROBES[name], "a row")();
    expect(answers[0]).not.toEqual(answers[1]);
    expect([await answerOf(given, ask), await answerOf(over(given, set), ask)]).toEqual(answers);
  });
});
