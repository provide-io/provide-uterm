//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A server and an SSH gateway in front of it, each on a port of its own, and the SSH clients that call there. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import ssh2 from "ssh2";
import { onTestFinished } from "vitest";
import { generateHostKey } from "../gateway/host-key.ts";
import { createKeys, type GatewayKeys } from "../gateway/key-files.ts";
import { ServerClient } from "../gateway/server-client.ts";
import { type RunningSshGateway, type SshGatewayOptions, startSshGateway } from "../gateway/ssh-gateway.ts";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import { type ServedApp, serveApp } from "../server/node-http.ts";
import { JWT_AUTH } from "./jwt-auth.ts";
import { ask, bearer, madeEarlier, NOW, serve } from "./served.ts";
import { requestShell } from "./ssh-shell.ts";

const LOOPBACK = "127.0.0.1";
export const ALICE = bearer("alice", ["operator"]);
export const ROOT = bearer("root", ["admin"]);

/** A directory of a test's own. */
export function scratch(): string {
  const directory = mkdtempSync(join(tmpdir(), "uterm-gateway-"));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

/** A key pair, and the line of its public half. */
export function newKey(kind: "ed25519" | "ecdsa" | "rsa" = "ed25519", bits?: number) {
  if (kind === "ed25519") {
    // One in 256 that the library makes has a public half that it cannot read itself.
    const privateKey = generateHostKey();
    const key = ssh2.utils.parseKey(privateKey) as ssh2.ParsedKey;
    return { privateKey, line: `${key.type} ${key.getPublicSSH().toString("base64")}` };
  }
  const made = ssh2.utils.generateKeyPairSync(kind as "rsa", { bits: bits ?? 256 });
  return { privateKey: made.private, line: made.public };
}
export type Key = ReturnType<typeof newKey>;

export interface Live {
  url: string;
  server: BootstrappedServer;
  client: ServerClient;
  gateway: RunningSshGateway;
  keys: GatewayKeys;
  /** The clock of all of them. */
  clock: { now: number };
  /** End the server, and put a new one on its port that knows the same keys. */
  restart(): Promise<BootstrappedServer>;
  addKey(key: Key, who?: Record<string, string>, more?: Record<string, unknown>): Promise<string>;
}

/** Both, for as long as the test runs. */
export async function live(options: Partial<SshGatewayOptions> = {}): Promise<Live> {
  const keys = createKeys(join(scratch(), "office"));
  // The server has to know its address before it is there.
  const later: { app?: ServedApp } = {};
  const known = () => later.app as ServedApp;
  const running = await serveApp({
    handle: (...asked) => known().handle(...asked),
    upgrade: (...asked) => known().upgrade(...asked),
    start: async () => async () => undefined,
  });
  const url = running.baseUrl;
  const sessions = [
    { session_id: "lobby", display_name: "The lobby", visibility: "public", input_mode: "open" },
    { session_id: "alices", display_name: "The alices", visibility: "private", owner: "alice" },
    { session_id: "bobs", display_name: "The bobs", visibility: "private", owner: "bob" },
  ];
  const auth = { ...JWT_AUTH, gateways: [{ id: "office", public_key: keys.publicPem }] };
  const plane = { backend: "sqlite", database_url: `sqlite:///${join(scratch(), "state.db")}` };
  const document = { auth, server: { public_base_url: url }, control_plane: plane };
  const clock = { now: NOW };
  let stop = async () => {};
  const start = async (one: BootstrappedServer) => {
    later.app = one.app;
    stop = await one.app.start();
    await ask(one, "POST", "/api/sessions/lobby/connect");
    return one;
  };
  const server = await start(
    madeEarlier(
      (now) => serve(sessions, document, { now }),
      () => clock.now,
    ),
  );
  const client = new ServerClient({ url, gatewayId: "office", key: keys.passKey, now: () => clock.now });
  const gateway = await startSshGateway({ server: client, keys, bind: LOOPBACK, port: 0, ...options });
  onTestFinished(async () => {
    await gateway.close();
    await running.close();
    await stop();
  });
  return {
    url,
    server,
    client,
    gateway,
    keys,
    clock,
    async restart() {
      await stop();
      return start(serve(sessions, document, { now: () => clock.now }));
    },
    async addKey(key, who = ALICE, more = {}) {
      const { status, body } = await ask(
        server,
        "POST",
        "/api/ssh-keys",
        { public_key: key.line, name: "k", ...more },
        who,
      );
      if (status !== 200) {
        throw new Error(JSON.stringify(body));
      }
      return body.fingerprint;
    },
  };
}

/** What an SSH client is told on its way in, and the client if it got there. */
export interface Call {
  banners: string[];
  client: ssh2.Client;
  /** Why it did not get in. */
  refused?: Error;
}

/** Call the gateway at `port`. */
export function call(port: number, options: Partial<ssh2.ConnectConfig> = {}): Promise<Call> {
  const client = new ssh2.Client();
  onTestFinished(() => void client.destroy());
  const banners: string[] = [];
  return new Promise((resolve) => {
    client
      .on("banner", (text) => banners.push(text))
      .on("ready", () => resolve({ banners, client }))
      .on("error", (refused) => resolve({ banners, client, refused }))
      .on("close", () => resolve({ banners, client, refused: new Error("closed") }))
      .connect({ host: LOOPBACK, port, username: "lobby", ...options });
  });
}

/** A shell of a client: what it shows, and how it ends. */
export class Shell {
  shown = "";
  /** Resolves with the exit status when it has ended. */
  readonly ended: Promise<number | undefined>;
  readonly channel: ssh2.ClientChannel;
  #news: () => void = () => undefined;

  constructor(channel: ssh2.ClientChannel) {
    this.channel = channel;
    let status: number | undefined;
    channel.on("exit", (code) => {
      status = code as number;
    });
    this.ended = new Promise((resolve) => channel.on("close", () => resolve(status)));
    channel.setEncoding("utf8").on("data", (text: string) => {
      this.shown += text;
      this.#news();
    });
  }

  static open(client: ssh2.Client, terminal: ssh2.PseudoTtyOptions | false = {}, env = {}): Promise<Shell> {
    return new Promise((resolve, reject) => {
      requestShell(client, terminal, env, (error, channel) => (error ? reject(error) : resolve(new Shell(channel))));
    });
  }

  /** Wait until it shows `text`, and forget what it showed as far as there. */
  async until(text: string): Promise<string> {
    while (!this.shown.includes(text)) {
      await new Promise<void>((resolve) => {
        this.#news = resolve;
      });
    }
    const end = this.shown.indexOf(text) + text.length;
    const seen = this.shown.slice(0, end);
    this.shown = this.shown.slice(end);
    return seen;
  }
}
