//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Logging in with an SSH key: a gateway in front of a server, both of them real. */

import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import ssh2 from "ssh2";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import type { BrowserPeer } from "../server/ws/browser-peer.ts";
import { getLogger } from "../telemetry/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ALICE, call, type Key, live, newKey, ROOT, Shell, scratch } from "../testing/live-gateway.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask } from "../testing/served.ts";
import { NoAnswerError, NoSshLoginError, type SocketEnd, type TerminalSocket, type Visitor } from "./server-client.ts";
import { CANNOT_ASK, LOST, NO_SSH_LOGIN, NOT_LET_IN, VISIT_TIMES } from "./ssh-visit.ts";

vi.mock("../telemetry/index.ts", { spy: true });

const {
  terminals: TERMINALS,
  environments: ENVIRONMENTS,
  environment_timing: TIMING,
} = loadGolden<{
  environment_timing: { first: number; late_name: string; late_value: string; accepted: boolean; next: number }[];
  terminals: { columns: number; rows: number; scrolled: number }[];
  environments: { name: string; variables: { name: string; value_bytes: number }[]; taken: number; ends: boolean }[];
}>("gatewaylogin_golden.json");

const GREETING = "Signed in as alice (operator)\r\n";
const PROMPT = "user> ";

/** What a client does that has only these keys. */
const with_ = (...keys: Key[]): Partial<ssh2.ConnectConfig> => ({
  authHandler: keys.map(({ privateKey }) => ({ type: "publickey", username: "lobby", key: privateKey })),
});

/** The same under another name. */
const named = (username: string, { privateKey }: Key): Partial<ssh2.ConnectConfig> => ({ username, privateKey });

/** A gateway that knows Alice's key, and the key. */
async function withAlice(options: Parameters<typeof live>[0] = {}) {
  const at = await live(options);
  const key = newKey();
  return { ...at, key, fingerprint: await at.addKey(key) };
}

/** What a stranger's bare connection reads until it is closed. */
async function readAll(port: number): Promise<string> {
  const socket = connect(port, "127.0.0.1");
  onTestFinished(() => void socket.destroy());
  let read = "";
  socket.setEncoding("utf8").on("data", (text: string) => {
    read += text;
  });
  socket.on("error", () => undefined);
  await once(socket, "close");
  return read;
}

/** ssh2 only offers client environment options at shell startup. */
function lateVariable(shell: Shell, name: string, value: string): void {
  const { outgoing, _client: sender } = shell.channel as unknown as {
    outgoing: { id: number };
    _client: { _protocol: { env(channel: number, name: string, value: string, wantReply: boolean): void } };
  };
  sender._protocol.env(outgoing.id, name, value, false);
}

describe("a connection", () => {
  it("is not compressed", async () => {
    const { gateway, key } = await withAlice();
    const packed = await call(gateway.port, { ...with_(key), algorithms: { compress: ["zlib", "zlib@openssh.com"] } });
    expect(String(packed.refused)).toContain("no matching C->S compression");
    const { refused } = await call(gateway.port, { ...with_(key), algorithms: { compress: ["zlib", "none"] } });
    expect(refused).toBeUndefined();
  });

  /** So many variables with names of 4 bytes, and `extra` bytes more. */
  const variables = (count: number, bytes: number) =>
    Object.fromEntries(
      Array.from({ length: count }, (_, at) => [
        `V${100 + at}`,
        "x".repeat(Math.floor(bytes / count) - 4 + (at < bytes % count ? 1 : 0)),
      ]),
    );

  it.each([
    [32, 1024, true],
    [33, 1000, false],
    [32, 1025, false],
    [1, 1025, false],
  ])("may say %i things of its environment in %i bytes: %s", async (count, bytes, stays) => {
    const { gateway, key } = await withAlice();
    const { client } = await call(gateway.port, with_(key));
    const isClosed = once(client, "close").then(() => "closed");
    const shell = Shell.open(client, {}, variables(count, bytes)).then((one) => one.until(PROMPT));
    expect(await Promise.race([shell.then(() => "open"), isClosed])).toBe(stays ? "open" : "closed");
  });

  it.each(ENVIRONMENTS)(
    "keeps a running shell open after late environment updates: $name",
    async ({ variables: said }) => {
      const { gateway, key } = await withAlice();
      const { client } = await call(gateway.port, with_(key));
      const isClosed = once(client, "close").then(() => "closed");
      const shell = await Shell.open(client);
      await shell.until(PROMPT);
      for (const { name, value_bytes: length } of said) lateVariable(shell, name, "x".repeat(length));
      shell.channel.write("echo there\r");
      expect(await Promise.race([shell.until("there").then(() => "open"), isClosed])).toBe("open");
    },
  );

  it.each(TIMING)("leaves room for the next shell after a late update", async (row) => {
    const { gateway, key } = await withAlice();
    const { client } = await call(gateway.port, with_(key));
    const first = await Shell.open(client, {}, variables(row.first, 4 * row.first));
    await first.until(PROMPT);
    lateVariable(first, row.late_name, row.late_value);
    const second = await Shell.open(client, {}, variables(row.next, 4 * row.next));
    await second.until(PROMPT);
    first.channel.write("echo there\r");
    expect(await first.until("there")).toContain("there");
  });

  it("may say no more in several shells than in one", async () => {
    const { gateway, key } = await withAlice();
    const { client } = await call(gateway.port, with_(key));
    const isClosed = once(client, "close");
    const shell = await Shell.open(client, {}, variables(20, 200));
    await shell.until(PROMPT);
    const second = Shell.open(client, {}, variables(13, 130));
    await Promise.all([isClosed, expect(second).rejects.toThrow()]);
  });
});

describe("a known key", () => {
  it("is a part of its fingerprint in the log", async () => {
    const log = recording();
    vi.mocked(getLogger).mockReturnValue(log.logger);
    onTestFinished(() => void vi.mocked(getLogger).mockRestore());
    const { gateway, key, fingerprint } = await withAlice();
    await call(gateway.port, with_(key));
    const shown = `${fingerprint.slice(0, "SHA256:".length + 32)}...`;
    expect(log.events("gateway_logged_in")).toEqual([{ fingerprint: shown, address: "127.0.0.1" }]);
  });

  it("opens the session that the user name says", async () => {
    const { gateway, key } = await withAlice();
    const { client, banners } = await call(gateway.port, with_(key));
    const shell = await Shell.open(client, { term: "xterm-256color" });
    expect((await shell.until(PROMPT)).startsWith(GREETING)).toBe(true);
    shell.channel.write("/say hällo 😀\r");
    await shell.until("hällo 😀");
    expect(banners).toEqual([]);
    shell.channel.end();
    expect(await shell.ended).toBe(0);
  });

  it("shows the sessions its holder may open under a name that is none of them", async () => {
    const { gateway, key } = await withAlice();
    for (const username of ["nobody", "bobs"]) {
      const shell = await Shell.open((await call(gateway.port, named(username, key))).client);
      expect(await shell.until("leave: ")).toBe(
        `${GREETING}The sessions you may open:\r\n   1  The alices  (alices)\r\n` +
          "   2  The lobby  (lobby)\r\nNumber, or q to leave: ",
      );
      shell.channel.write("q\r");
      expect(await shell.ended).toBe(0);
    }
  });

  it("gets in after one that is not known, whose holder is told so", async () => {
    const { gateway, key, url } = await withAlice();
    const { client, banners } = await call(gateway.port, with_(newKey(), key));
    await (await Shell.open(client)).until(PROMPT);
    expect(banners).toHaveLength(1);
    expect(banners[0]).toMatch(
      /^The key SHA256:[^ ]{43} is not known here, or its holder has not signed in for a while\.\r\n/,
    );
    expect(banners[0]).toContain(`\r\nSign in and look at ${url}/app/ssh-keys\r\n`);
  });

  it.each([
    ["ecdsa", 256],
    ["ecdsa", 384],
    ["ecdsa", 521],
    ["rsa", 3072],
  ] as const)("may be of the kind %s with %i bits", async (kind, bits) => {
    const at = await live();
    const key = newKey(kind, bits);
    await at.addKey(key);
    expect((await call(at.gateway.port, with_(key))).refused).toBeUndefined();
  });

  // The library's client looks at less of what it is told than OpenSSH does.
  it.skipIf(spawnSync("ssh", ["-V"]).error !== undefined).each([
    ["ed25519", "ssh-ed25519"],
    // The library does not announce the first of them.
    ["rsa", "rsa-sha2-512,rsa-sha2-256"],
  ] as const)("opens it for the ssh of the system: %s, %s", async (kind, algorithm) => {
    const at = await live();
    const key = newKey(kind, 3072);
    await at.addKey(key);
    const directory = scratch();
    const [known, own] = [join(directory, "known_hosts"), join(directory, "id")];
    writeFileSync(known, `[127.0.0.1]:${at.gateway.port} ${at.keys.hostKeyLine}\n`);
    writeFileSync(own, key.privateKey, { mode: 0o600 });
    const options = [
      `UserKnownHostsFile=${known}`,
      "GlobalKnownHostsFile=/dev/null",
      "StrictHostKeyChecking=yes",
      "BatchMode=yes",
      "IdentitiesOnly=yes",
      "IdentityAgent=none",
      `PubkeyAcceptedAlgorithms=${algorithm}`,
    ].flatMap((option) => ["-o", option]);
    const caller = spawn("ssh", [
      "-F",
      "none",
      "-T",
      "-p",
      `${at.gateway.port}`,
      "-i",
      own,
      ...options,
      "nobody@127.0.0.1",
    ]);
    let [shown, said] = ["", ""];
    caller.stdout.on("data", (data: Buffer) => {
      shown += data;
    });
    caller.stderr.on("data", (data: Buffer) => {
      said += data;
    });
    caller.stdin.write("q\r");
    const [code] = await once(caller, "close");
    expect(shown, said).toContain(`${GREETING}The sessions you may open:`);
    expect(code).toBe(0);
  });

  it("makes an admin no more than an operator", async () => {
    const at = await live();
    const key = newKey();
    await at.addKey(key, ROOT);
    const shell = await Shell.open((await call(at.gateway.port, with_(key))).client);
    expect(await shell.until("\n")).toBe("Signed in as root (operator)\r\n");
  });

  it("ends what it opened when it is removed, and nothing else", async () => {
    const { gateway, key, fingerprint, server, addKey } = await withAlice();
    const other = newKey();
    await addKey(other);
    const { client } = await call(gateway.port, with_(key));
    const [shell, kept] = [await Shell.open(client), await Shell.open((await call(gateway.port, with_(other))).client)];
    await Promise.all([shell.until(PROMPT), kept.until(PROMPT)]);
    await ask(server, "DELETE", `/api/ssh-keys/${fingerprint}`, undefined, ALICE);
    await shell.until("\r\nThe server has ended this connection: this SSH key was removed\r\n");
    expect(await shell.ended).toBe(1);
    // The SSH connection is still there, but it opens nothing any more.
    const again = await Shell.open(client);
    expect(await again.ended).toBe(1);
    expect(again.shown).toBe(`${NOT_LET_IN}\r\n`);
    kept.channel.write("/say here\r");
    await kept.until("here");
  });

  it("waits for a server that is lost", async () => {
    const { gateway, key, server } = await withAlice({ times: { ...VISIT_TIMES, reconnectDelayMs: 20 } });
    const shell = await Shell.open((await call(gateway.port, with_(key))).client);
    await shell.until(PROMPT);
    for (const browser of server.hub.registry.get("lobby")?.browsers.keys() ?? []) {
      (browser as BrowserPeer).close(1012, "restart");
    }
    await shell.until(LOST);
    expect(await shell.until(PROMPT)).toContain(PROMPT);
  });

  it("waits for a server that has started again, and takes no pass in its first seconds", async () => {
    const times = { ...VISIT_TIMES, reconnectDelayMs: 300 };
    const { gateway, key, server, clock, restart } = await withAlice({ times });
    const shell = await Shell.open((await call(gateway.port, with_(key))).client);
    await shell.until(PROMPT);
    const [browser] = server.hub.registry.get("lobby")?.browsers.keys() ?? [];
    const again = await restart();
    (browser as BrowserPeer).close(1012, "restart");
    await expect.poll(() => again.metrics.get("auth_failures_ws_total"), { timeout: 4000 }).toBeGreaterThan(0);
    // Somebody who comes now is not told that they are not let in.
    const { banners, refused } = await call(gateway.port, with_(key));
    expect(refused).toBeDefined();
    expect(banners).toEqual([`${CANNOT_ASK}\r\n`]);
    clock.now += 3;
    expect((await shell.until(PROMPT)).replaceAll(`\r\n${LOST}\r\n`, "")).not.toMatch(/server/);
  });

  it("opens a shell and nothing else", async () => {
    const { gateway, key } = await withAlice();
    const { client } = await call(gateway.port, with_(key));
    const wishes: ((done: (error?: Error | null) => void) => void)[] = [
      (done) => client.exec("id", done),
      (done) => client.subsys("sftp", done),
      (done) => client.forwardOut("127.0.0.1", 1, "127.0.0.1", 22, done),
      (done) => client.openssh_forwardOutStreamLocal("/var/run/docker.sock", done),
      (done) => client.forwardIn("127.0.0.1", 0, done), // codespell:ignore
      (done) => client.openssh_forwardInStreamLocal("/tmp/x", done),
      (done) => client.shell({}, { x11: true }, done),
    ];
    for (const wish of wishes) {
      expect(await new Promise((resolve) => wish(resolve))).toBeInstanceOf(Error);
    }
    await (await Shell.open(client, false)).until(PROMPT);
  });

  it("has so many shells at once", async () => {
    const { gateway, key } = await withAlice({ limits: { shells: 2 } });
    const { client } = await call(gateway.port, with_(key));
    const [first, second] = [await Shell.open(client), await Shell.open(client)];
    await second.until(PROMPT);
    await expect(Shell.open(client)).rejects.toThrow();
    first.channel.close();
    await first.ended;
    await vi.waitFor(() => Shell.open(client));
  });
});

/** A socket that says `messages` and is open until it is closed. */
function socketWith(...messages: string[]): TerminalSocket & { heard: string } {
  let end: (how: SocketEnd) => void = () => undefined;
  const ended = new Promise<SocketEnd>((resolve) => {
    end = resolve;
  });
  const say = async function* () {
    yield* messages;
    await ended;
  };
  return {
    heard: "",
    messages: say(),
    ended,
    async send(text) {
      this.heard += text;
    },
    close: async () => end({ code: 1000, reason: "" }),
  };
}

describe("the terminal that somebody brings", () => {
  it.each([
    [{ term: "xterm" }, {}, "\x1b[31mx"],
    [{ term: "xterm-256color" }, { LANG: "C" }, "\x1b[38;5;196mx"],
    [{ term: "xterm-256color" }, { COLORTERM: "truecolor" }, "\x1b[38;2;255;0;0mx"],
    [false, {}, "\x1b[38;2;255;0;0mx"],
  ] as const)("says which colours it has: %j %j", async (terminal, env, shown) => {
    const { gateway, key, client } = await withAlice();
    vi.spyOn(client, "terminal").mockResolvedValue(socketWith("\x1b[38;2;255;0;0mx"));
    const shell = await Shell.open((await call(gateway.port, with_(key))).client, terminal, env);
    expect(await shell.until("mx")).toBe(`${GREETING}${shown}`);
  });

  it("may change its size", async () => {
    const { gateway, key, client } = await withAlice();
    const frame = encodeControlFrame({ type: "snapshot", screen: "a" });
    vi.spyOn(client, "terminal").mockImplementation(async () => socketWith(frame));
    const caller = (await call(gateway.port, named("nobody", key))).client;
    for (const [resize, rows] of [
      [false, 4],
      [true, 7],
    ] as const) {
      const shell = await Shell.open(caller, { rows: 4 });
      await shell.until("leave: ");
      if (resize) {
        shell.channel.setWindow(7, 80, 0, 0);
      }
      shell.channel.write("1\r");
      expect(await shell.until("\x1b[Ha")).toBe(`1\r\n${"\r\n".repeat(rows)}\x1b[!p\x1b[2J\x1b[Ha`);
    }
  });

  it("is no larger than the reference takes it to be", async () => {
    const { gateway, key, client } = await withAlice();
    const frame = encodeControlFrame({ type: "snapshot", screen: "a" });
    vi.spyOn(client, "terminal").mockImplementation(async () => socketWith(frame));
    for (const { columns, rows, scrolled } of TERMINALS) {
      const shell = await Shell.open((await call(gateway.port, with_(key))).client, { cols: columns, rows });
      const shown = await shell.until("\x1b[Ha");
      expect(shown.slice(GREETING.length).split("\r\n").length - 1, `${columns} x ${rows}`).toBe(scrolled);
    }
  });

  it("is waited for when it does not keep up, and waits when the server does not", async () => {
    const { gateway, key, client } = await withAlice();
    const size = 6_000_000;
    const socket = socketWith("y".repeat(size));
    let taken = 0;
    let go: () => void = () => undefined;
    const going = new Promise<void>((resolve) => {
      go = resolve;
    });
    socket.send = async (text) => {
      await going;
      taken += text.length;
    };
    vi.spyOn(client, "terminal").mockResolvedValue(socket);
    const caller = (await call(gateway.port, with_(key))).client;
    const channel = await new Promise<ssh2.ClientChannel>((resolve, reject) => {
      caller.shell({}, (error, opened) => (error ? reject(error) : resolve(opened)));
    });
    let isWritten = false;
    channel.write(Buffer.alloc(size, "x"), () => {
      isWritten = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(isWritten).toBe(false);
    go();
    await vi.waitFor(() => expect(taken).toBe(size), 10_000);
    let shown = 0;
    channel.on("data", (data: Buffer) => {
      shown += data.length;
    });
    await vi.waitFor(() => expect(shown).toBe(size + GREETING.length), 10_000);
  }, 30_000);

  it("has one shell, however often one is asked for", async () => {
    const { gateway, key, client } = await withAlice();
    const { client: caller } = await call(gateway.port, with_(key));
    const shell = await Shell.open(caller);
    await shell.until(PROMPT);
    const opened = vi.spyOn(client, "person");
    const { outgoing } = shell.channel as unknown as { outgoing: { id: number } };
    const { _protocol: protocol } = caller as unknown as {
      _protocol: { shell(id: number, reply: boolean): void };
    };
    protocol.shell(outgoing.id, false);
    shell.channel.write("/say again\r");
    await shell.until("again");
    expect(opened).not.toHaveBeenCalled();
  });

  it("may be gone before the server has answered", async () => {
    const { gateway, key, client } = await withAlice();
    const person = await client.person({ fingerprint: `SHA256:${"A".repeat(43)}`, address: "192.0.2.7" }).catch(() => ({
      subject: "alice",
      role: "viewer",
      sessions: [{ sessionId: "lobby", displayName: "The lobby" }],
    }));
    let answer: () => void = () => undefined;
    const asked = vi.spyOn(client, "person").mockImplementation(
      () =>
        new Promise((resolve) => {
          answer = () => resolve(person);
        }),
    );
    const opened = vi.spyOn(client, "terminal");
    const caller = (await call(gateway.port, with_(key))).client;
    await Shell.open(caller);
    await vi.waitFor(() => expect(asked).toHaveBeenCalled());
    caller.destroy();
    await new Promise((resolve) => setTimeout(resolve, 50));
    answer();
    await gateway.close();
    expect(opened).not.toHaveBeenCalled();
  });

  it("is closed as failed when something here is at fault", async () => {
    const { gateway, key, client } = await withAlice();
    vi.spyOn(client, "person").mockRejectedValue(new Error("broken"));
    const shell = await Shell.open((await call(gateway.port, with_(key))).client);
    expect([await shell.ended, shell.shown]).toEqual([1, ""]);
  });
});

describe("nobody else", () => {
  it.each([
    ["no key", { authHandler: ["none"] }],
    ["a password", { password: "guess", authHandler: ["password"] }], // pragma: allowlist secret
    ["answers to questions", { tryKeyboard: true, authHandler: ["keyboard-interactive"] }],
  ] as const)("gets in with %s", async (_what, options) => {
    const { gateway } = await withAlice();
    const { refused, banners } = await call(gateway.port, options as unknown as Partial<ssh2.ConnectConfig>);
    expect(refused).toBeInstanceOf(Error);
    expect(banners).toEqual([]);
  });

  it("gets in with a kind of key that no server takes", async () => {
    const { gateway } = await withAlice();
    const { refused, banners } = await call(gateway.port, with_(newKey("rsa", 2048)));
    expect(refused).toBeInstanceOf(Error);
    expect(banners).toEqual([expect.stringMatching(/^The key SHA256:\S{43} cannot be used here: .*RSA.*\r\n$/)]);
  });

  it("gets in with the public half of a key", async () => {
    // Anybody can offer anybody's public key; only the signature says who is there.
    const { gateway, key } = await withAlice();
    const [known, mine] = [key, newKey()].map(
      ({ privateKey }) => ssh2.utils.parseKey(privateKey) as ssh2.ParsedKey,
    ) as [ssh2.ParsedKey, ssh2.ParsedKey];
    class Forger extends ssh2.BaseAgent<ssh2.ParsedKey> {
      getIdentities(done: (error: undefined, keys: ssh2.ParsedKey[]) => void): void {
        done(undefined, [known]);
      }
      sign(_key: unknown, data: Buffer, _options: unknown, done?: unknown): void {
        (done as (error: undefined, signature: Buffer) => void)(undefined, mine.sign(data));
      }
    }
    const { refused } = await call(gateway.port, { agent: new Forger() as never, authHandler: ["agent"] });
    expect(refused).toBeInstanceOf(Error);
  });

  it.each([
    [new NoAnswerError(), CANNOT_ASK],
    [new NoSshLoginError(), NO_SSH_LOGIN],
    [new Error("broken"), CANNOT_ASK],
  ])("gets in while the server cannot be asked: %s", async (error, told) => {
    const { gateway, key, client } = await withAlice();
    vi.spyOn(client, "isKnown").mockRejectedValue(error);
    const { refused, banners } = await call(gateway.port, with_(key));
    expect(refused).toBeInstanceOf(Error);
    expect(banners).toEqual([`${told}\r\n`]);
  });
});

describe("a gateway", () => {
  it("hears of six keys on one connection, and asks about each once", async () => {
    const { gateway, key, client } = await withAlice();
    const asked = vi.spyOn(client, "isKnown");
    const strangers = Array.from({ length: 6 }, () => newKey());
    expect((await call(gateway.port, with_(...strangers.slice(1), key))).refused).toBeUndefined();
    expect(asked).toHaveBeenCalledTimes(6);
    const { refused, banners } = await call(gateway.port, with_(...strangers, key));
    expect(refused?.message).toContain("NO_MORE_AUTH_METHODS_AVAILABLE");
    expect(banners).toHaveLength(6);
  });

  it("does not wait for ever for somebody to log in", async () => {
    const { gateway } = await withAlice({ limits: { loginTimeoutMs: 100 } });
    expect(await readAll(gateway.port)).toBe("SSH-2.0-provide-uterm\r\n");
  });

  it("goes on when somebody speaks something else", async () => {
    const { gateway, key } = await withAlice();
    for (const said of ["GET / HTTP/1.1\r\n\r\n", `SSH-2.0-x\r\n${"\0".repeat(200)}`]) {
      const socket = connect(gateway.port, "127.0.0.1");
      onTestFinished(() => void socket.destroy());
      socket.on("error", () => undefined).resume();
      socket.write(said);
      await once(socket, "close");
    }
    expect((await call(gateway.port, with_(key))).refused).toBeUndefined();
  });

  it("has room for so many, and more for those who have logged in", async () => {
    const { gateway, key } = await withAlice({ limits: { waitingPerPlace: 1, connections: 2 } });
    const waiting = connect(gateway.port, "127.0.0.1");
    await once(waiting, "data");
    expect(await readAll(gateway.port)).toBe("");
    waiting.destroy();
    await vi.waitFor(async () => expect((await call(gateway.port, with_(key))).refused).toBeUndefined());
    expect((await call(gateway.port, with_(key))).refused).toBeUndefined();
    expect(await readAll(gateway.port)).toBe("");
  });

  it("tells the server where somebody is, and which key they hold", async () => {
    const { gateway, key, client, keys } = await withAlice();
    const asked = vi.spyOn(client, "isKnown");
    let shown: Buffer | undefined;
    const hostVerifier = (found: Buffer) => {
      shown = found;
      return true;
    };
    await call(gateway.port, { ...with_(key), hostVerifier });
    const visitor: Visitor = (asked.mock.calls[0] as [Visitor])[0];
    expect(visitor).toEqual({ fingerprint: expect.stringMatching(/^SHA256:[^=]{43}$/), address: "127.0.0.1" });
    // And the client which gateway it is at.
    expect(shown?.toString("base64")).toBe(keys.hostKeyLine.split(" ")[1]);
  });

  it("lets go of everybody when it is closed", async () => {
    const { gateway, key } = await withAlice();
    const { client } = await call(gateway.port, with_(key));
    const shell = await Shell.open(client);
    await shell.until(PROMPT);
    await gateway.close();
    await shell.ended;
    expect((await call(gateway.port, with_(key))).refused).toBeInstanceOf(Error);
  });

  it("does not start where somebody else is listening", async () => {
    const { gateway, client, keys } = await withAlice();
    const { startSshGateway } = await import("./ssh-gateway.ts");
    const options = { server: client, keys, bind: "127.0.0.1", port: gateway.port };
    await expect(startSshGateway(options)).rejects.toThrow("EADDRINUSE");
    await expect(startSshGateway({ ...options, keys: { hostKey: "none" } })).rejects.toThrow();
  });
});
