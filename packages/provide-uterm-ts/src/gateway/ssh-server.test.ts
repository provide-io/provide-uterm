//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import ssh2, { Client } from "ssh2";
import { afterAll, describe, expect, it, onTestFinished, vi } from "vitest";
import { fingerprintFromOpensshBlob } from "../auth/index.ts";
import { SERVER_HOST, SSH_PORT } from "../defaults/index.ts";
import {
  DEFAULT_MAX_CONNECTIONS_PER_IP,
  generateHostKey,
  PermissiveAuthError,
  peerFrom,
  type RunningSshServer,
  resolveSshServerOptions,
  type SshClient,
  type SshConnectionHandler,
  type SshTerminal,
  startSshServer,
} from "./index.ts";

const scratch = mkdtempSync(join(tmpdir(), "uterm-sshd-"));
const running: RunningSshServer[] = [];

afterAll(async () => {
  await Promise.all(running.map((server) => server.close()));
  rmSync(scratch, { recursive: true, force: true });
});

/** Port zero: the system picks, so tests never collide or hardcode one. */
const EPHEMERAL = 0;

/** A client that offers its key and tries nothing else. */
const KEYED = { username: "u", authHandler: ["publickey"] };

/** Start a server bound to loopback, cleaned up at the end. */
async function serve(
  handler: SshConnectionHandler,
  options: Partial<Parameters<typeof startSshServer>[1]> = {},
): Promise<RunningSshServer> {
  const server = await startSshServer(handler, {
    host: SERVER_HOST,
    port: EPHEMERAL,
    hostKeyDir: join(scratch, "keys"),
    ...options,
  });
  running.push(server);
  return server;
}

/**
 * Connect, run a shell session, and return what the server sent back.
 *
 * Waits for the client's own close, not merely the stream's: a slot is given
 * back when the connection ends, so a test that reconnects immediately would
 * otherwise race the release.
 */
function converse(
  server: RunningSshServer,
  send: string,
  credentials: Record<string, unknown> = { username: "u", password: "p" },
): Promise<string> {
  return new Promise((resolve, reject) => {
    const client = new Client();
    let received = "";
    let ready = false;
    let failure: Error | undefined;

    client
      .on("ready", () => {
        ready = true;
        client.shell((error, stream) => {
          if (error) {
            failure = error;
            client.end();
            return;
          }
          stream.on("data", (chunk: Buffer) => {
            received += chunk.toString();
          });
          stream.on("close", () => client.end());
          stream.write(send);
          // The server may wait for the end of input; without this a handler
          // that reads to EOF never returns.
          stream.end();
        });
      })
      .on("error", (error: Error) => {
        failure = error;
      })
      .on("close", () => {
        if (failure !== undefined) {
          reject(failure);
        } else if (!ready) {
          reject(new Error("connection closed before it was ready"));
        } else {
          resolve(received);
        }
      })
      .connect({
        host: server.host,
        port: server.port,
        // The host key is generated per test run, so there is nothing to pin.
        hostVerifier: () => true,
        ...credentials,
      });
  });
}

/** A shell for `client`, which reads what it is shown, and when that has ended. */
function shellOf(
  client: Client,
  terminal: ssh2.PseudoTtyOptions = {},
  env = {},
): Promise<{ stream: ssh2.ClientChannel; closed: Promise<unknown> }> {
  return new Promise((resolve, reject) => {
    client.shell(terminal, { env }, (error, stream) => {
      if (error) {
        reject(error);
      } else {
        resolve({ closed: once(stream, "close"), stream: stream.resume() });
      }
    });
  });
}

/** A client that has been let in, for as long as the test runs. */
async function connected(server: RunningSshServer): Promise<Client> {
  const client = new Client();
  client.connect({
    host: server.host,
    port: server.port,
    username: "u",
    password: "p", // pragma: allowlist secret
    hostVerifier: () => true,
  });
  onTestFinished(() => void client.destroy());
  await once(client, "ready");
  return client;
}

describe("a live SSH server", () => {
  it("carries bytes both ways", async () => {
    // The reference marks its process factory no-cover as a live-connection
    // callback. This is that callback, actually connected to.
    const server = await serve(async (reader, writer) => {
      const data = await reader.read();
      writer.write(Buffer.from(`echo:${Buffer.from(data).toString()}`));
      await writer.drain();
      writer.close();
    });
    expect(await converse(server, "hello")).toBe("echo:hello");
  });

  it("binds the port it was given back", async () => {
    // Asking for zero and being told which port was taken is what makes a
    // test able to connect at all.
    const server = await serve(async (_reader, writer) => writer.close());
    expect(server.port).toBeGreaterThan(0);
    expect(server.host).toBe(SERVER_HOST);
  });

  it("tells the session who connected", async () => {
    let peer: unknown;
    const server = await serve(async (_reader, writer) => {
      peer = writer.getExtraInfo("peername");
      writer.close();
    });
    await converse(server, "x");
    expect(Array.isArray(peer)).toBe(true);
    expect((peer as [string, number])[0]).toBe(SERVER_HOST);
  });

  it("knows only who connected, not how", async () => {
    // The reference exposes exactly one field; anything else takes the
    // caller's default rather than leaking whatever the runtime happened to
    // carry.
    let other: unknown = "unset";
    const server = await serve(async (_reader, writer) => {
      other = writer.getExtraInfo("cipher", "fallback");
      writer.close();
    });
    await converse(server, "x");
    expect(other).toBe("fallback");
  });

  it("accepts a key the validator accepts", async () => {
    // The other authentication method, which reaches a different arm of the
    // check than a password does.
    const clientKey = generateHostKey("client");
    const offered: string[] = [];
    const server = await serve(
      async (_reader, writer) => {
        writer.write(Buffer.from("keyed in"));
        writer.close();
      },
      {
        publicKeyValidator: (user, key) => {
          offered.push(user);
          return (key as { algo?: string })?.algo === "ssh-ed25519";
        },
      },
    );
    expect(await converse(server, "x", { username: "u", privateKey: clientKey })).toBe("keyed in");
    expect(offered).toContain("u");
  });

  it("tells the session who signed for it", async () => {
    let seen: SshClient | undefined;
    const server = await serve(
      async (_reader, writer, client) => {
        seen = client;
        writer.close();
      },
      { keyResolver: { resolve: async (fingerprint) => ({ subject: "user:alice", claims: {}, fingerprint }) } },
    );
    // Named, because a server that checks nothing takes the "none" tried first.
    await converse(server, "x", { ...KEYED, privateKey: generateHostKey("client") });
    expect(seen?.identity?.subject).toBe("user:alice");
    expect(seen?.identity?.fingerprint).toBe(fingerprintFromOpensshBlob(seen?.key?.data ?? ""));
  });

  it("refuses a client that has only the public half of a key", async () => {
    // It can offer the key and be told to go on, and has nothing to sign with.
    const victim = ssh2.utils.parseKey(generateHostKey("victim")) as ssh2.ParsedKey;
    const own = ssh2.utils.parseKey(generateHostKey("own")) as ssh2.ParsedKey;
    class Pretender extends ssh2.BaseAgent {
      getIdentities(callback: (error: undefined, keys: ssh2.ParsedKey[]) => void): void {
        callback(undefined, [victim]);
      }
      sign(_key: unknown, data: Buffer, options: unknown, callback?: unknown): void {
        const done = (callback ?? options) as (error: undefined, signature: Buffer) => void;
        done(undefined, own.sign(data) as Buffer);
      }
    }
    const offered: string[] = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      publicKeyValidator: (user) => offered.push(user) > 0,
    });
    const credentials = { username: "u", agent: new Pretender(), authHandler: ["agent"] };
    await expect(converse(server, "x", credentials)).rejects.toThrow();
    expect(offered).toEqual(["u", "u"]);
  });

  it("refuses a key its resolver fails on", async () => {
    const events: string[] = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      keyResolver: { resolve: () => Promise.reject(new Error("directory is down")) },
      onEvent: (event) => events.push(event),
    });
    await expect(converse(server, "x", { ...KEYED, privateKey: generateHostKey("client") })).rejects.toThrow();
    expect(events).toContain("authentication_failed");
  });

  it("refuses a key the validator rejects", async () => {
    const server = await serve(async (_reader, writer) => writer.close(), {
      publicKeyValidator: () => false,
    });
    await expect(converse(server, "x", { username: "u", privateKey: generateHostKey("client") })).rejects.toThrow();
  });

  it("reads a session to its end", async () => {
    // A reader that never saw the close would hang the session forever.
    const server = await serve(async (reader, writer) => {
      const first = await reader.read();
      const second = await reader.read();
      writer.write(Buffer.from(`${Buffer.from(first).toString()}|${second.length}`));
      writer.close();
    });
    expect(await converse(server, "one")).toBe("one|0");
  });

  it("refuses a password the validator rejects", async () => {
    const server = await serve(async (_reader, writer) => writer.close(), {
      credentialsValidator: (user, password) => user === "u" && password === "right", // pragma: allowlist secret
    });
    await expect(converse(server, "x", { username: "u", password: "wrong" })).rejects.toThrow(); // pragma: allowlist secret
    expect(await converse(server, "x", { username: "u", password: "right" })).toBe(""); // pragma: allowlist secret
  });

  it("keeps one session's failure from taking the server down", async () => {
    // A handler that throws ends its own session and nothing else.
    let sessions = 0;
    const events: string[] = [];
    const server = await serve(
      async (_reader, writer) => {
        sessions += 1;
        if (sessions === 1) {
          throw new Error("first session fails");
        }
        writer.write(Buffer.from("second session works"));
        writer.close();
      },
      { onEvent: (event) => events.push(event) },
    );
    await converse(server, "x");
    expect(await converse(server, "x")).toBe("second session works");
    expect(events).toContain("session_failed");
  });

  it("caps concurrent connections from one address", async () => {
    // The limiter was ported and tested on its own; this is it actually
    // refusing a connection.
    const events: Array<Record<string, unknown>> = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      maxConnectionsPerIp: 1,
      onEvent: (event, detail) => {
        if (event === "connection_rejected") {
          events.push(detail);
        }
      },
    });

    // Hold one connection open while a second is attempted.
    const held = new Client();
    await new Promise<void>((resolve, reject) => {
      held
        .on("ready", () => resolve())
        .on("error", reject)
        .connect({
          host: server.host,
          port: server.port,
          username: "u",
          password: "p",
          hostVerifier: () => true,
        });
    });
    try {
      await expect(converse(server, "x")).rejects.toThrow();
      expect(events).toHaveLength(1);
      expect(events[0]?.reason).toBe("per-ip limit");
    } finally {
      held.end();
    }
  });

  it("gives a slot back when a connection ends", async () => {
    // Otherwise one connection would exhaust a cap of one for the life of
    // the process.
    const server = await serve(async (_reader, writer) => writer.close(), { maxConnectionsPerIp: 1 });
    await converse(server, "x");
    await converse(server, "x");
    expect(await converse(server, "x")).toBe("");
  });

  it("survives a client that is not speaking SSH", async () => {
    // A port scanner, a stray HTTP request, a broken client. None of them may
    // take the server down, and each is reported rather than swallowed.
    const events: string[] = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      onEvent: (event) => events.push(event),
    });

    await new Promise<void>((resolve) => {
      const socket = connect(server.port, server.host, () => {
        // A plausible banner followed by nonsense, so the failure happens in
        // the key exchange rather than the server waiting for more banner.
        socket.write("SSH-2.0-bogus\r\n");
        socket.write(Buffer.alloc(64, 0xff));
        socket.destroy();
      });
      socket.on("close", () => resolve());
      socket.on("error", () => resolve());
    });

    // Wait for the server to notice, without pinning how long it takes.
    for (let attempt = 0; attempt < 50 && !events.includes("client_error"); attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    expect(events).toContain("client_error");
    // The server is still answering.
    expect(await converse(server, "x")).toBe("");
  });

  it("lets a client show its key that first asks what there is", async () => {
    let seen: SshClient | undefined;
    const server = await serve(
      async (_reader, writer, client) => {
        seen = client;
        writer.close();
      },
      { keyResolver: { resolve: async (fingerprint) => ({ subject: "user:alice", claims: {}, fingerprint }) } },
    );
    await converse(server, "x", { username: "u", privateKey: generateHostKey("client") });
    expect(seen?.identity?.subject).toBe("user:alice");
  });

  it("lets in nobody but the owner of a known key, where one is required", async () => {
    const known = generateHostKey("known");
    const own = (ssh2.utils.parseKey(known) as ssh2.ParsedKey).getPublicSSH();
    const server = await serve(
      async (_reader, writer, client) => {
        writer.write(Buffer.from(String(client.identity?.subject)));
        writer.close();
      },
      {
        // Which makes it one that authenticates, wherever it listens.
        host: "0.0.0.0",
        requireIdentity: true,
        keyResolver: {
          resolve: async (fingerprint, { pubkeyBlob }) =>
            own.equals(Buffer.from(pubkeyBlob as Uint8Array))
              ? { subject: "user:alice", claims: {}, fingerprint }
              : undefined,
        },
      },
    );
    expect(await converse(server, "x", { username: "u", privateKey: known })).toBe("user:alice");
    await expect(converse(server, "x", { username: "u", privateKey: generateHostKey("other") })).rejects.toThrow();
    await expect(converse(server, "x")).rejects.toThrow();
    await expect(
      converse(server, "x", { username: "u", password: "p", authHandler: ["keyboard-interactive"], tryKeyboard: true }), // pragma: allowlist secret
    ).rejects.toThrow();
  });

  it("tells the session what terminal it is", async () => {
    let seen: SshTerminal | undefined;
    const server = await serve(async (_reader, writer, _client, terminal) => {
      seen = terminal;
      writer.close();
    });
    const client = await connected(server);
    const env = { COLORTERM: "truecolor", LANG: "C", TERM: "x".repeat(300) };
    await (await shellOf(client, { term: "xterm-256color" }, env)).closed;
    // Of the environment only what the colours depend on, and only at a sane length.
    expect(seen).toEqual({ term: "xterm-256color", env: { COLORTERM: "truecolor" } });

    await (await shellOf(client, { term: "x".repeat(300) })).closed;
    expect(seen).toEqual({ term: "", env: {} });
  });

  it("has a client wait whose session does not read, and a session whose client does not", async () => {
    let read = (): void => {};
    const reading = new Promise<void>((resolve) => {
      read = resolve;
    });
    const size = 8_000_000;
    let taken = 0;
    const server = await serve(async (reader, writer) => {
      await reading;
      while (taken < size) {
        taken += (await reader.read()).length;
      }
      writer.write(Buffer.alloc(size));
      await writer.drain();
      writer.close();
    });
    const client = await connected(server);
    const stream = await new Promise<ssh2.ClientChannel>((resolve, reject) => {
      client.shell((error, opened) => (error ? reject(error) : resolve(opened)));
    });
    let written = false;
    stream.write(Buffer.alloc(size), () => {
      written = true;
    });
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(written).toBe(false);
    read();
    await vi.waitFor(() => expect(taken).toBe(size), 10_000);
    let received = 0;
    stream.on("data", (chunk: Buffer) => {
      received += chunk.length;
    });
    await once(stream, "close");
    expect(received).toBe(size);
  }, 20_000);

  it("gives one connection only so many sessions, and each only one shell", async () => {
    let sessions = 0;
    const server = await serve(async (reader) => {
      sessions += 1;
      await reader.read();
    });
    const client = await connected(server);
    const shell = () => shellOf(client);
    const open = await Promise.all(Array.from({ length: 8 }, shell));
    await expect(shell()).rejects.toThrow();
    expect(sessions).toBe(8);
    // Asked for a second time on a channel that has its shell.
    const [{ stream: first, closed }] = open as [Awaited<ReturnType<typeof shell>>];
    const { _client: own, outgoing } = first as unknown as {
      _client: { _protocol: { shell(id: number, reply: boolean): void } };
      outgoing: { id: number };
    };
    own._protocol.shell(outgoing.id, false);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(sessions).toBe(8);
    first.close();
    await closed;
    await vi.waitFor(shell);
  });

  it("outlives a session that still talks to a client who has left it", async () => {
    let told = false;
    const server = await serve(async (_reader, writer) => {
      // It does not even listen, and does not know.
      await new Promise((resolve) => setTimeout(resolve, 100));
      writer.write(Buffer.from("are you there?"));
      await writer.drain();
      writer.close();
      told = true;
    });
    const { stream, closed } = await shellOf(await connected(server));
    stream.close();
    await closed;
    await vi.waitFor(() => expect(told).toBe(true));
    expect(await converse(server, "")).toBe("are you there?");
  });

  it("drops a client that has no session", async () => {
    const events: string[] = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      sessionTimeoutMs: 300,
      onEvent: (event) => events.push(event),
    });
    // One that says nothing at all, and one that has had its session.
    const silent = connect(server.port, server.host).resume();
    await once(silent, "close");
    expect(events).toContain("connection_without_session");
    const client = await connected(server);
    const over = once(client, "close");
    await (await shellOf(client)).closed;
    await over;
    expect(events.filter((event) => event === "connection_without_session")).toHaveLength(2);
  });

  it("hangs up on a client that guesses and guesses", async () => {
    const guesses: string[] = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      credentialsValidator: (_user, password) => guesses.push(password) < 0,
    });
    const client = new Client();
    client.on("error", () => undefined);
    const over = once(client, "close");
    let guess = 0;
    client.connect({
      host: server.host,
      port: server.port,
      username: "u",
      hostVerifier: () => true,
      authHandler: () => {
        guess += 1;
        return { type: "password", username: "u", password: String(guess) }; // pragma: allowlist secret
      },
    } as ssh2.ConnectConfig);
    await over;
    expect(guesses).toHaveLength(7);
  });

  it("has a new key every run when it is given none, and the one it is given", async () => {
    const seen: string[] = [];
    const hostVerifier = (key: Buffer) => seen.push(key.toString("base64")) > 0;
    const own = generateHostKey("own");
    for (const options of [{}, {}, { hostKey: own }]) {
      const server = await startSshServer(async (_reader, writer) => writer.close(), {
        host: SERVER_HOST,
        port: EPHEMERAL,
        ...options,
      });
      running.push(server);
      await converse(server, "x", { username: "u", password: "p", hostVerifier }); // pragma: allowlist secret
    }
    expect(new Set(seen).size).toBe(3);
    expect(seen[2]).toBe((ssh2.utils.parseKey(own) as ssh2.ParsedKey).getPublicSSH().toString("base64"));
  });

  it("ends the sessions that are open when it is closed", async () => {
    let ended = false;
    const server = await serve(async (reader) => {
      await reader.read();
      ended = true;
    });
    const client = await connected(server);
    client.on("error", () => undefined);
    const over = once(client, "close");
    await shellOf(client);
    await server.close();
    expect(ended).toBe(true);
    await over;
  });

  it("says so when it cannot listen, or has no key it can use", async () => {
    const server = await serve(async (_reader, writer) => writer.close());
    await expect(serve(async () => undefined, { port: server.port })).rejects.toThrow("EADDRINUSE");
    await expect(serve(async () => undefined, { hostKey: "no key" })).rejects.toThrow("Cannot parse privateKey");
  });

  it("reports the port it started on", async () => {
    const events: Array<{ event: string; detail: Record<string, unknown> }> = [];
    const server = await serve(async (_reader, writer) => writer.close(), {
      onEvent: (event, detail) => events.push({ event, detail }),
    });
    expect(events[0]?.event).toBe("server_started");
    expect(events[0]?.detail.port).toBe(server.port);
  });

  it("stops listening when closed", async () => {
    const server = await startSshServer(async (_reader, writer) => writer.close(), {
      host: SERVER_HOST,
      port: EPHEMERAL,
      hostKeyDir: join(scratch, "keys"),
    });
    await server.close();
    await expect(converse(server, "x")).rejects.toThrow();
  });
});

describe("the defaults a server fills in", () => {
  // Asserted without binding: taking the default port would mean holding
  // 2222, which is neither reliable nor this test's business.

  it("binds every address by default", () => {
    // Which is exactly why the permissive-auth refusal exists.
    expect(resolveSshServerOptions({ hostKeyDir: "x" }).host).toBe("0.0.0.0");
  });

  it("takes the platform's SSH port by default", () => {
    expect(resolveSshServerOptions({ hostKeyDir: "x" }).port).toBe(SSH_PORT);
  });

  it("caps connections per address by default", () => {
    expect(resolveSshServerOptions({ hostKeyDir: "x" }).maxConnectionsPerIp).toBe(DEFAULT_MAX_CONNECTIONS_PER_IP);
  });

  it("keeps what it was given", () => {
    expect(resolveSshServerOptions({ hostKeyDir: "x", host: "10.0.0.1", port: 22, maxConnectionsPerIp: 1 })).toEqual({
      host: "10.0.0.1",
      port: 22,
      maxConnectionsPerIp: 1,
    });
  });

  it("reads the peer address a connection reports", () => {
    expect(peerFrom({ ip: "10.0.0.2", port: 5003 })).toEqual(["10.0.0.2", 5003]);
  });

  it("reports no peer where there is no address", () => {
    // Not exempt from the limit — the limiter counts it under its own bucket
    // — but there is nothing to tell a session about.
    expect(peerFrom(undefined)).toBeUndefined();
    expect(peerFrom({})).toBeUndefined();
    expect(peerFrom({ port: 5003 })).toBeUndefined();
  });

  it("supplies a port for an address that arrives without one", () => {
    expect(peerFrom({ ip: "10.0.0.2" })).toEqual(["10.0.0.2", 0]);
  });
});

describe("what the server refuses to start as", () => {
  it("will not accept any credential on a public bind", async () => {
    // The policy was ported and tested on its own; this is the server
    // actually refusing to come up.
    await expect(
      startSshServer(async (_reader, writer) => writer.close(), {
        host: "0.0.0.0",
        port: EPHEMERAL,
        hostKeyDir: join(scratch, "keys"),
      }),
    ).rejects.toThrow(PermissiveAuthError);
  });

  it("starts on a public bind with a validator", async () => {
    const server = await serve(async (_reader, writer) => writer.close(), {
      host: "0.0.0.0",
      credentialsValidator: () => true,
    });
    expect(server.port).toBeGreaterThan(0);
  });

  it("starts on a public bind with an explicit opt-in", async () => {
    const server = await serve(async (_reader, writer) => writer.close(), {
      host: "0.0.0.0",
      allowUnauthenticated: true,
    });
    expect(server.port).toBeGreaterThan(0);
  });

  it("does not generate a host key when it refuses", async () => {
    // A server that must not start should leave nothing behind.
    const directory = join(scratch, "unused-keys");
    await expect(
      startSshServer(async (_reader, writer) => writer.close(), {
        host: "0.0.0.0",
        port: EPHEMERAL,
        hostKeyDir: directory,
      }),
    ).rejects.toThrow(PermissiveAuthError);
    expect(() => rmSync(join(directory, "ssh_host_key"))).toThrow();
  });
});
