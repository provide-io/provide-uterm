//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Each connector, against something of its kind that really listens. */

import { once } from "node:events";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import type { IncomingMessage } from "node:http";
import { type AddressInfo, createServer, type Socket } from "node:net";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import ssh2, { type AuthContext, type Connection, type ServerChannel } from "ssh2";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocketServer } from "ws";
import { ConnectorRefusedError, type SessionConnector, type WorkerMessage } from "../../connectors/index.ts";
import { EgressBlockedError } from "../../egress/index.ts";
import type { Logger } from "../../telemetry/index.ts";
import { loadGolden } from "../../testing/golden.ts";
import { SessionHub } from "../session-hub.ts";
import { SessionRegistry } from "../session-registry.ts";
import { SessionRuntimes } from "../session-runtime.ts";
import { sessionDefinitionFrom } from "../session-status.ts";
import { writeAll } from "./byte-reader.ts";
import { dialTarget } from "./dial-target.ts";
import { hostedConnectors } from "./index.ts";
import { KnownHosts } from "./known-hosts.ts";
import { HostedPty } from "./pty.ts";
import { connectSsh } from "./ssh.ts";
import { connectWebSocket } from "./websocket.ts";

const HERE = "127.0.0.1";
const warn = vi.fn();
const CONNECTORS = hostedConnectors({ warn } as unknown as Logger);
const cleanups: (() => unknown)[] = [];

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) {
    await cleanup();
  }
  warn.mockClear();
});

function made(type: string, config: Record<string, unknown>): SessionConnector {
  const connector = (CONNECTORS.get(type) as NonNullable<ReturnType<typeof CONNECTORS.get>>)("one", "One", config);
  cleanups.push(() => connector.stop());
  return connector;
}

/** Poll until what was printed has `text` in it. */
async function printed(connector: SessionConnector, text: string): Promise<string> {
  let seen = "";
  await expect
    .poll(
      async () => {
        const messages: WorkerMessage[] = await connector.pollMessages();
        seen += messages.map((one) => (one.type === "term" ? one.data : "")).join("");
        return seen;
      },
      { interval: 1, timeout: 5000 },
    )
    .toContain(text);
  return seen;
}

/** Something that listens for plain connections. */
async function listen(onSocket: (socket: Socket) => void): Promise<number> {
  const sockets = new Set<Socket>();
  const server = createServer((socket) => {
    sockets.add(socket);
    socket.on("error", () => undefined);
    onSocket(socket);
  });
  server.listen(0, HERE);
  await once(server, "listening");
  cleanups.push(() => {
    for (const socket of sockets) {
      socket.destroy();
    }
    server.close();
  });
  return (server.address() as AddressInfo).port;
}

const PUBLIC = { blockPrivate: false };

const golden = loadGolden<{ cannot_run: { command: string }[] }>("sessionruntime_golden.json");

describe("where a session goes", () => {
  it("is judged by what its name stands for, and not looked up again", async () => {
    const port = await listen(() => undefined);
    const resolve = vi.fn(async () => [HERE]);
    const socket = await dialTarget("console.example", port, 1, { blockPrivate: false, resolve });
    expect(socket.remoteAddress).toBe(HERE);
    socket.destroy();
    expect(resolve).toHaveBeenCalledOnce();
    await expect(dialTarget("console.example", port, 1, { blockPrivate: true, resolve })).rejects.toThrow(
      EgressBlockedError,
    );
  });

  it.each([
    ["telnet", (port: number) => ({ host: HERE, port })],
    ["ssh", (port: number) => ({ host: HERE, port, insecure_no_host_check: true })],
    ["websocket", (port: number) => ({ url: `ws://${HERE}:${port}/` })],
  ])("%s: is never dialled when it is off limits", async (type, config) => {
    const reached = vi.fn();
    const port = await listen(reached);
    const connector = made(type, { ...config(port), block_private_connector_targets: true });
    await expect(connector.start()).rejects.toThrow(EgressBlockedError);
    expect(connector.isConnected()).toBe(false);
    expect(reached).not.toHaveBeenCalled();
  });
});

describe("writing", () => {
  it("is over when the stream has room, and fails when there is no stream", async () => {
    const stream = new PassThrough();
    await writeAll(stream, Buffer.from("x"));
    stream.destroy();
    await expect(writeAll(stream, Buffer.from("y"))).rejects.toThrow();
  });
});

describe("telnet", () => {
  it("prints what comes, types what is typed, and notices the end", async () => {
    let peer: Socket | undefined;
    const port = await listen((socket) => {
      peer = socket;
      socket.write("login: ");
      socket.on("data", (data) => {
        if (data.includes("tim")) {
          socket.end("hello tim");
        }
      });
    });
    const connector = made("telnet", { host: HERE, port });
    await connector.start();
    await printed(connector, "login: ");
    // Nothing for a while is not the end.
    expect(await connector.pollMessages()).toEqual([]);
    expect(await connector.pollMessages()).toEqual([]);
    await connector.handleInput("tim");
    await printed(connector, "hello tim");
    await connector.pollMessages();
    expect(connector.isConnected()).toBe(false);
    expect(peer).toBeDefined();
  });

  it.each(["end", "resetAndDestroy"] as const)("shows the last words of one that has gone: %s", async (goes) => {
    const port = await listen((socket) => {
      socket.on("error", () => undefined);
      socket.write("last words", () => setTimeout(() => socket[goes](), 50));
    });
    const connector = made("telnet", { host: HERE, port });
    await connector.start();
    await new Promise((resolve) => setTimeout(resolve, 200));
    const said = [];
    for (let typed = 0; typed < 3; typed += 1) {
      said.push(...(await connector.handleInput("x")));
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    while (connector.isConnected()) {
      said.push(...(await connector.pollMessages()));
    }
    expect(said.filter(({ type }) => type === "term").map(({ data }) => data)).toEqual(["last words"]);
  });

  it("loses nothing that comes between two reads", async () => {
    let peer: Socket | undefined;
    const port = await listen((socket) => {
      peer = socket;
    });
    const connector = made("telnet", { host: HERE, port });
    await connector.start();
    // Given up on: what it was waiting for has to reach the next one.
    expect(await connector.pollMessages()).toEqual([]);
    peer?.write("late");
    await printed(connector, "late");
  });

  it("says who it could not reach", async () => {
    const port = await listen(() => undefined);
    for (const cleanup of cleanups.splice(0)) {
      cleanup();
    }
    const connector = made("telnet", { host: HERE, port });
    await expect(connector.start()).rejects.toThrow(`Failed to connect to ${HERE}:${port}`);
  });

  it("notices a connection that breaks", async () => {
    const port = await listen((socket) => {
      socket.once("data", () => socket.resetAndDestroy());
    });
    const connector = made("telnet", { host: HERE, port });
    await connector.start();
    const connected = async () => {
      await connector.pollMessages();
      return connector.isConnected();
    };
    await expect.poll(connected, { interval: 1 }).toBe(false);
  });
});

describe("a WebSocket", () => {
  async function endpoint(options: Partial<ConstructorParameters<typeof WebSocketServer>[0]> = {}) {
    const server = new WebSocketServer({ host: HERE, port: 0, ...options });
    await once(server, "listening");
    cleanups.push(() => {
      for (const socket of server.clients) {
        socket.terminate();
      }
      server.close();
    });
    return { server, url: `ws://${HERE}:${(server.address() as AddressInfo).port}/` };
  }

  it("prints text and bytes, types what is typed, and notices the end", async () => {
    const { server, url } = await endpoint();
    server.on("connection", (socket) => {
      socket.send("text ");
      socket.send(Buffer.from("bytes "));
      socket.on("message", (data) => {
        socket.send(`got ${data}`);
        socket.close();
      });
    });
    const connector = made("websocket", { url });
    await connector.start();
    await printed(connector, "bytes ");
    expect(await connector.pollMessages()).toEqual([]);
    await connector.handleInput("ls");
    await printed(connector, "got ls");
    await connector.pollMessages();
    expect(connector.isConnected()).toBe(false);
  });

  it("lets the endpoint wait when nobody reads", async () => {
    const { server, url } = await endpoint();
    const many = "x".repeat(300_000);
    server.on("connection", (socket) => {
      for (let sent = 0; sent < 6; sent++) {
        socket.send(many);
      }
      socket.send("the end");
    });
    const connector = made("websocket", { url });
    await connector.start();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(await printed(connector, "the end")).toHaveLength(6 * many.length + "the end".length);
  });

  it("does not outlive its session, whatever is unread", async () => {
    const { server, url } = await endpoint();
    let closed = false;
    server.on("connection", (socket) => {
      socket.on("close", () => {
        closed = true;
      });
      for (let sent = 0; sent < 6; sent++) {
        socket.send("x".repeat(300_000));
      }
    });
    const connector = made("websocket", { url });
    await connector.start();
    await connector.stop();
    await expect.poll(() => closed).toBe(true);
    const socket = await connectWebSocket(url, PUBLIC);
    await socket.close();
    await socket.close();
    await expect(socket.receive()).rejects.toThrow("the endpoint has gone");
    await expect(socket.send("late")).rejects.toThrow();
  });

  it.each([
    [302, Error, "WebSocket upgrade redirect refused"],
    [403, ConnectorRefusedError, "server rejected WebSocket connection"],
    [503, Error, "server rejected WebSocket connection"],
  ])("is told no with %d", async (status, kind, why) => {
    const { url } = await endpoint({
      verifyClient: (_info: { req: IncomingMessage }, answer: (ok: boolean, status: number) => void) =>
        answer(false, status),
    });
    const refused = await made("websocket", { url })
      .start()
      .catch((error: unknown) => error);
    expect(refused).toBeInstanceOf(kind);
    expect((refused as Error).constructor).toBe(kind);
    expect((refused as Error).message).toBe(`${why}: HTTP ${status}`);
  });

  it("has a port that goes without saying", async () => {
    await expect(connectWebSocket(`ws://${HERE}/`, { blockPrivate: true })).rejects.toThrow(EgressBlockedError);
  });

  it("notices an endpoint that breaks off", async () => {
    const { server, url } = await endpoint();
    server.on("connection", (_socket, request) => request.socket.resetAndDestroy());
    const connector = made("websocket", { url });
    await connector.start();
    await expect
      .poll(async () => (await connector.pollMessages()).length > 0 && connector.isConnected(), { interval: 1 })
      .toBe(false);
    await expect.poll(() => connector.isConnected()).toBe(false);
  });

  it("does not wait for ever for an endpoint that says nothing", async () => {
    const port = await listen(() => undefined);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const opening = connectWebSocket(`ws://${HERE}:${port}/`, PUBLIC).catch((error: Error) => error.message);
      await vi.waitFor(() => expect(vi.getTimerCount()).toBeGreaterThan(0));
      await vi.advanceTimersByTimeAsync(10_000);
      expect(await opening).toBe("timed out during opening handshake");
    } finally {
      vi.useRealTimers();
    }
  });

  it("proves who it is when it should", async () => {
    // A port that speaks no TLS: what matters is that it was asked to.
    const port = await listen((socket) => {
      socket.once("data", (data) => {
        expect(data[0]).toBe(0x16);
        socket.destroy();
      });
    });
    await expect(connectWebSocket(`wss://${HERE}:${port}/`, PUBLIC)).rejects.toThrow();
  });
});

describe("ssh", () => {
  /** A pair of keys that can be read back: once in a few hundred times, ssh2 writes one that cannot. */
  function keys(make: () => { private: string; public: string }) {
    for (;;) {
      const pair = make();
      if (!(ssh2.utils.parseKey(pair.private) instanceof Error)) {
        return pair;
      }
    }
  }
  const HOST = keys(() => ssh2.utils.generateKeyPairSync("ed25519"));
  const RSA = keys(() => ssh2.utils.generateKeyPairSync("rsa", { bits: 2048 }));
  const CLIENT = keys(() => ssh2.utils.generateKeyPairSync("ed25519"));
  const publicPart = (written: string) => written.split(" ").slice(0, 2).join(" ");

  /** A host that lets in whoever `admits` says, and runs `shell` for them. */
  async function host(admits: (context: AuthContext) => unknown, shell: (channel: ServerChannel) => void) {
    const connections = new Set<Connection>();
    const server = new ssh2.Server({ hostKeys: [RSA.private, HOST.private] }, (connection) => {
      connections.add(connection);
      connection.on("error", () => undefined);
      connection.on("authentication", (context) => {
        if (admits(context) === true) {
          context.accept();
        } else if (context.method !== "keyboard-interactive" || context.submethods === undefined) {
          context.reject(["publickey", "password", "keyboard-interactive"]);
        }
      });
      connection.on("session", (accept) => {
        const session = accept();
        session.on("pty", (acceptPty, _reject, info) => {
          acceptPty();
          session.once("shell", (acceptShell) => {
            const channel = acceptShell();
            channel.write(`${info.term} ${info.cols}x${info.rows}\r\n`);
            shell(channel);
          });
        });
      });
    });
    server.listen(0, HERE);
    await once(server, "listening");
    cleanups.push(() => {
      for (const connection of connections) {
        connection.end();
      }
      server.close();
    });
    return { port: (server.address() as AddressInfo).port, connections };
  }

  const anybody = (context: AuthContext) => context.method === "none";
  const idle = () => undefined;

  /** A file that vouches for a key on a port. */
  function knownHosts(port: number, key: string): string {
    const folder = mkdtempSync(join(tmpdir(), "uterm-known-hosts-"));
    cleanups.push(() => rmSync(folder, { recursive: true, force: true }));
    const file = join(folder, "known_hosts");
    writeFileSync(file, key === "" ? "" : `[${HERE}]:${port} ${publicPart(key)}\n`);
    return file;
  }

  it("prints what the shell does, types what is typed, and ends it", async () => {
    let ended = false;
    const { port, connections } = await host(anybody, (channel) => {
      channel.on("data", (data: Buffer) => channel.write(`you said ${data}`));
      channel.on("end", () => {
        ended = true;
      });
    });
    const connector = made("ssh", { host: HERE, port, insecure_no_host_check: true });
    expect(warn).toHaveBeenCalledWith({ session_id: "one", host: HERE }, "ssh_connector_no_known_hosts");
    await connector.start();
    await printed(connector, "ansi 80x25");
    expect(await connector.pollMessages()).toEqual([]);
    await connector.handleInput("ls");
    await printed(connector, "you said ls");
    const closed = once([...connections][0] as Connection, "close");
    await connector.stop();
    await closed;
    expect(ended).toBe(true);
  });

  it.each([
    { settings: {}, text: "é界🙂", bytes: Buffer.from("é界🙂") },
    { settings: { encoding: "cp437" }, text: "é╔", bytes: Buffer.from([130, 201]) },
  ])("uses the same encoding in both directions with $settings", async ({ settings, text, bytes }) => {
    const typed: Buffer[] = [];
    const { port } = await host(anybody, (channel) => {
      channel.on("data", (data: Buffer) => {
        typed.push(data);
        channel.write(data);
      });
    });
    const connector = made("ssh", { host: HERE, port, known_hosts: knownHosts(port, HOST.public), ...settings });
    await connector.start();
    await connector.handleInput(text);
    await printed(connector, text);
    expect(Buffer.concat(typed)).toEqual(bytes);
  });

  it("hears nothing more from a shell that has ended", async () => {
    const { port } = await host(anybody, (channel) => {
      channel.end("bye");
    });
    const connector = made("ssh", { host: HERE, port, insecure_no_host_check: true });
    await connector.start();
    await printed(connector, "bye");
    expect(await connector.pollMessages()).toEqual([]);
  });

  it("offers the session's keys, then its password, and nothing else", async () => {
    const offered: string[] = [];
    const { port } = await host((context) => {
      offered.push(context.method);
      return context.method === "password" && context.password === "secret"; // pragma: allowlist secret
    }, idle);
    const config = { host: HERE, port, insecure_no_host_check: true, password: "secret" }; // pragma: allowlist secret
    await made("ssh", { ...config, client_key: CLIENT.private }).start();
    expect(offered).toEqual(["none", "publickey", "password"]);
  });

  it.each([
    [["Password: "], ["secret"]],
    [["One-time code: "], []],
    [["Password: ", "Code: "], []],
    [[], []],
  ])("answers %j with %j", async (questions, expected) => {
    let answers: string[] | undefined;
    const { port } = await host((context) => {
      if (context.method === "keyboard-interactive") {
        context.prompt(
          questions.map((prompt) => ({ prompt, echo: false })),
          (given) => {
            answers = given;
            context.accept();
          },
        );
        return undefined;
      }
      return false;
    }, idle);
    const config = { host: HERE, port, insecure_no_host_check: true, password: "secret" }; // pragma: allowlist secret
    await made("ssh", config)
      .start()
      .catch(() => undefined);
    // A wrong number of answers never reaches whoever asked.
    expect(answers ?? []).toEqual(expected);
  });

  it("is let in with a key that was carried", async () => {
    const { port } = await host((context) => context.method === "publickey", idle);
    const connector = made("ssh", { host: HERE, port, insecure_no_host_check: true, client_keys: [CLIENT.private] });
    await connector.start();
    expect(connector.isConnected()).toBe(true);
  });

  it("is not let in", async () => {
    const { port } = await host(() => false, idle);
    const connector = made("ssh", { host: HERE, port, insecure_no_host_check: true });
    await expect(connector.start()).rejects.toThrow("All configured authentication methods failed");
    expect(connector.isConnected()).toBe(false);
  });

  it.each([
    ["the first kind it is asked for", HOST.public],
    ["another kind", RSA.public],
  ])("trusts a host whose key is known: %s", async (_name, key) => {
    const { port } = await host(anybody, idle);
    const connector = made("ssh", { host: HERE, port, known_hosts: knownHosts(port, key) });
    await connector.start();
    expect(connector.isConnected()).toBe(true);
    expect(warn).not.toHaveBeenCalled();
  });

  it.each([
    ["shows another key than the known one", CLIENT.public, "is not the key known for"],
    ["nobody knows", "", "no key is known for"],
  ])("trusts no host that %s", async (_name, key, why) => {
    const admits = vi.fn(anybody);
    const { port } = await host(admits, idle);
    const connector = made("ssh", { host: HERE, port, known_hosts: knownHosts(port, key), password: "secret" }); // pragma: allowlist secret
    await expect(connector.start()).rejects.toThrow(`host key verification failed: `);
    await expect(connector.start()).rejects.toThrow(why);
    expect(admits).not.toHaveBeenCalled();
  });

  it("trusts nobody by a file it cannot read", async () => {
    const file = knownHosts(1, "");
    const start = () => made("ssh", { host: HERE, port: 1, known_hosts: file }).start();
    writeFileSync(file, "nonsense");
    await expect(start()).rejects.toThrow(ConnectorRefusedError);
    await expect(start()).rejects.toThrow("line 1: not a host key");
    writeFileSync(file, "#".repeat(4 * 1024 * 1024 + 1));
    await expect(start()).rejects.toThrow("larger than");
    rmSync(file);
    await expect(start()).rejects.toThrow("ENOENT");
    expect(() => new KnownHosts("")).not.toThrow();
  });

  it("does not take a host that hangs up for one that let it in", async () => {
    const port = await listen((socket) => socket.end());
    await expect(made("ssh", { host: HERE, port, insecure_no_host_check: true }).start()).rejects.toThrow();
  });

  it("is told when there is no shell to have", async () => {
    const server = new ssh2.Server({ hostKeys: [HOST.private] }, (connection) => {
      connection.on("error", () => undefined);
      connection.on("authentication", (context) => context.accept());
      connection.on("session", (_accept, reject) => reject());
    });
    server.listen(0, HERE);
    await once(server, "listening");
    cleanups.push(() => server.close());
    const { port } = server.address() as AddressInfo;
    await expect(made("ssh", { host: HERE, port, insecure_no_host_check: true }).start()).rejects.toThrow(
      "Channel open failure",
    );
  });

  it("lets go of a connection that is already gone", async () => {
    const { port, connections } = await host(anybody, idle);
    const session = await connectSsh(
      {
        host: HERE,
        port,
        username: "u",
        password: undefined,
        knownHosts: undefined,
        clientKeys: [],
        cols: 80,
        rows: 25,
      },
      PUBLIC,
    );
    [...connections][0]?.end();
    await expect.poll(async () => (await session.read(1).catch(() => undefined))?.data.length).toBe(1);
    await expect
      .poll(
        async () =>
          session.write(Buffer.from("x")).then(
            () => "written",
            () => "gone",
          ),
        { interval: 5 },
      )
      .toBe("gone");
    await session.closeConnection();
    await session.closeConnection();
  });
});

describe("a program of this machine's", () => {
  const program = (script: string, more: Record<string, unknown> = {}) =>
    made("pty", { command: "/bin/sh", args: ["-c", script], ...more });

  async function screen(connector: SessionConnector, text: string): Promise<string> {
    let shown = "";
    await expect
      .poll(
        async () => {
          await connector.pollMessages();
          shown = String((await connector.getSnapshot()).screen);
          return shown;
        },
        { timeout: 5000 },
      )
      .toContain(text);
    return shown;
  }

  it("runs with its arguments, environment and size, and echoes nothing", async () => {
    const connector = program('echo "$GREETING $(stty size)"; read line; echo "got $line"', {
      env: { GREETING: "hi" },
      cols: 100,
      rows: 30,
    });
    await connector.start();
    await screen(connector, "hi 30 100");
    await connector.handleInput("typed\n");
    expect(await screen(connector, "got typed")).not.toMatch(/typed[\s\S]*typed/);
  });

  it("sees nothing of the server's secrets", async () => {
    vi.stubEnv("UTERM_WORKER_BEARER_TOKEN", "the-servers-own");
    vi.stubEnv("LC_TIME", "C");
    const connector = program('echo "[$UTERM_WORKER_BEARER_TOKEN$MINE$LC_TIME]"', { env: { MINE: "mine-" } });
    await connector.start().finally(() => vi.unstubAllEnvs());
    await screen(connector, "[mine-C]");
  });

  it("does not echo what is typed before it runs", async () => {
    const connector = program('read line; echo "got $line"');
    await connector.start();
    await connector.handleInput("early\n");
    expect(await screen(connector, "got early")).toBe("got early\r\n");
  });

  it("is ended with its session, asked or not", async () => {
    const connector = program('trap "" HUP; echo $$; while :; do sleep 0.05; done');
    await connector.start();
    const pid = Number(/\d+/.exec(await screen(connector, "\n"))?.[0]);
    expect(process.kill(pid, 0)).toBe(true);
    await connector.stop();
    await expect
      .poll(() => {
        try {
          return process.kill(pid, 0);
        } catch {
          return false;
        }
      })
      .toBe(false);
    await connector.stop();
  });

  it("may name the account the server has", async () => {
    const own = userInfo();
    for (const config of [{ username: own.username }, { run_as_uid: own.uid }]) {
      const connector = program("echo ok", config);
      await connector.start();
      await screen(connector, "ok");
    }
  });

  it.each([
    [{ username: "somebody-else" }, "its own account"],
    [{ run_as_uid: 4242 }, "its own account"],
    [{ run_as_uid: userInfo().uid, run_as_gid: 4242 }, "its own account"],
    [{ username: "tim", password: "secret" }, "PAM"], // pragma: allowlist secret
    [{ inject: true }, "capture library"],
  ])("is refused what this server cannot do: %j", async (config, why) => {
    const refused = await program("echo never", config)
      .start()
      .catch((error: unknown) => error);
    expect(refused).toBeInstanceOf(ConnectorRefusedError);
    expect((refused as Error).message).toContain(why);
  });

  it.each(golden.cannot_run)("says why it cannot be run: $command", async ({ command, ...said }) => {
    const registry = new SessionRegistry(
      [sessionDefinitionFrom({ session_id: "one", connector_type: "pty", connector_config: { command } }, "")],
      false,
    );
    const build = (_id: string, _name: string, type: string, config: Record<string, unknown>) => made(type, config);
    await new SessionRuntimes(registry, new SessionHub(), { build }).start("one");
    const { lifecycle_state, connected, last_error, stopped_at } = registry.status("one") ?? {};
    expect({ lifecycle_state, connected, last_error, stopped_at_set: stopped_at !== null }).toEqual(said);
  });

  it("is no directory", async () => {
    await expect(made("pty", { command: tmpdir() }).start()).rejects.toThrow(
      new ConnectorRefusedError(`cannot run ${tmpdir()}: permission denied`),
    );
  });

  it("is known by its name", () => {
    expect(program("true")).toBeInstanceOf(HostedPty);
    expect([...CONNECTORS.keys()].sort()).toEqual(["pty", "pty_capture", "ssh", "telnet", "ushell", "websocket"]);
  });
});

const { modes } = loadGolden<{ modes: { configured: string; set_before: string | null; welcome: string }[] }>(
  "ushellscreen_golden.json",
);
it.each(modes)(
  "ushell starts in $configured with $set_before set before polling",
  async ({ configured, set_before, welcome }) => {
    const shell = made("ushell", { input_mode: configured });
    await shell.start();
    if (set_before !== null) {
      expect(await shell.setMode(set_before)).toMatchObject([{ type: "worker_hello", input_mode: set_before }]);
    }
    expect(await shell.pollMessages()).toMatchObject([{ type: "worker_hello", input_mode: welcome }, { type: "term" }]);
  },
);
