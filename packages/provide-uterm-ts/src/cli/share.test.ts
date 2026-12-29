//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { CHANNEL_DATA, encodeFrame } from "../tunnel/index.ts";
import {
  type BridgeSource,
  bridgeLoop,
  howLong,
  planShare,
  READ_SIZE,
  resolveDisplayName,
  resolveToken,
  resolveWsEndpoint,
  type ShareArgs,
  type ShareEnvironment,
} from "./index.ts";

interface ShareGolden {
  tokens: Array<{
    name: string;
    token: string | null;
    token_file: string | null;
    file_contents: Record<string, string>;
    resolved: string | null;
  }>;
  display_names: Array<{
    name: string;
    display_name: string | null;
    user: string;
    node: string;
    resolved: string;
  }>;
  commands: Array<{
    name: string;
    server: string;
    attach: boolean;
    cmd: string[] | null;
    tunnel_info: Record<string, unknown>;
    log: Array<Array<unknown>>;
    ran: { ws_endpoint?: string; worker_token?: string; attach?: boolean };
    stdout: string;
    stderr: string;
    exit_code: number | null;
  }>;
  bridges: Array<{
    name: string;
    reads: Array<string | null>;
    receives: Array<string | null>;
    is_attach: boolean;
    lost: boolean;
    log: Array<Array<unknown>>;
  }>;
}

const golden = loadGolden<ShareGolden>("share_golden.json");

/** The surroundings the corpus ran against. */
function environmentFor(
  files: Record<string, string>,
  user: string | "raises" = "ada",
  node = "workstation",
): ShareEnvironment {
  return {
    readTokenFile: (path) => files[path],
    defaultTokenFile: "/home/ada/.uterm/token",
    getUser: () => {
      if (user === "raises") {
        throw new Error("no such user");
      }
      return user;
    },
    hostname: () => node,
  };
}

describe("where the bearer token comes from", () => {
  it.each(golden.tokens)("$name", (record) => {
    // The corpus names each path rather than quoting it: the reference ran
    // against a temporary directory, and a corpus holding that path could
    // never be checked for drift.
    const environment = environmentFor(record.file_contents);
    const args: ShareArgs = {
      server: "https://warp.example",
      ...(record.token === null ? {} : { token: record.token }),
      ...(record.token_file === null ? {} : { tokenFile: record.token_file }),
    };
    expect(resolveToken(args, environment) ?? null).toBe(record.resolved);
  });

  it("lets a flag beat a file", () => {
    // So a stale credential on disk can be overridden without deleting it.
    const environment = environmentFor({ "/tmp/t": "from-file" });
    expect(resolveToken({ server: "s", token: "from-flag", tokenFile: "/tmp/t" }, environment)).toBe("from-flag");
  });

  it("does not let an empty flag beat a file", () => {
    // The reference tests the value for truth, so `--token ""` is not an
    // instruction to share without one.
    const environment = environmentFor({ "/tmp/t": "from-file" });
    expect(resolveToken({ server: "s", token: "", tokenFile: "/tmp/t" }, environment)).toBe("from-file");
  });

  it("falls back to the default file when nobody named one", () => {
    const environment = environmentFor({ "/home/ada/.uterm/token": "from-default" });
    expect(resolveToken({ server: "s" }, environment)).toBe("from-default");
  });

  it("trims what it reads, since a file ends with a newline", () => {
    const environment = environmentFor({ "/tmp/t": "  tok  \n" });
    expect(resolveToken({ server: "s", tokenFile: "/tmp/t" }, environment)).toBe("tok");
  });

  it("tells a file holding nothing from a file that is not there", () => {
    // Both are falsy to whoever asks, but they are not the same answer.
    expect(resolveToken({ server: "s", tokenFile: "/tmp/t" }, environmentFor({ "/tmp/t": "   \n" }))).toBe("");
    expect(resolveToken({ server: "s", tokenFile: "/tmp/t" }, environmentFor({}))).toBeUndefined();
  });

  it("shares without a token when there is none anywhere", () => {
    expect(resolveToken({ server: "s" }, environmentFor({}))).toBeUndefined();
  });
});

describe("what the session is called", () => {
  it.each(golden.display_names)("$name", (record) => {
    const environment = environmentFor({}, record.user, record.node);
    expect(
      resolveDisplayName(
        { server: "s", ...(record.display_name === null ? {} : { displayName: record.display_name }) },
        environment,
      ),
    ).toBe(record.resolved);
  });

  it("uses the name given rather than working one out", () => {
    expect(resolveDisplayName({ server: "s", displayName: "my session" }, environmentFor({}))).toBe("my session");
  });

  it("still labels a session when the user cannot be named", () => {
    expect(resolveDisplayName({ server: "s" }, environmentFor({}, "raises"))).toBe("unknown@workstation");
  });

  it("still labels a session when the host cannot be named", () => {
    expect(resolveDisplayName({ server: "s" }, environmentFor({}, "ada", ""))).toBe("ada@localhost");
  });
});

describe("where the websocket is", () => {
  it("upgrades the scheme when joining a path to its server", () => {
    // A session shared over TLS must be carried over TLS: a share that
    // silently drops to cleartext is worse than one that fails.
    expect(resolveWsEndpoint("https://warp.example", "/tunnel/abc")).toBe("wss://warp.example/tunnel/abc");
    expect(resolveWsEndpoint("http://warp.example", "/tunnel/abc")).toBe("ws://warp.example/tunnel/abc");
  });

  it("takes an absolute endpoint as it stands", () => {
    // The server may put the tunnel somewhere else entirely.
    for (const endpoint of ["wss://elsewhere.example/t", "ws://elsewhere.example/t"]) {
      expect(resolveWsEndpoint("https://warp.example", endpoint)).toBe(endpoint);
    }
  });

  it("does not double the slash between server and path", () => {
    expect(resolveWsEndpoint("https://warp.example/", "/tunnel/abc")).toBe("wss://warp.example/tunnel/abc");
    expect(resolveWsEndpoint("https://warp.example///", "/tunnel/abc")).toBe("wss://warp.example/tunnel/abc");
  });

  it("rewrites a scheme wherever it appears, as the reference does", () => {
    // The reference replaces unanchored, so a server whose path mentions
    // `http://` has that rewritten too. Carried over: a port that resolved a
    // different URL would be the worse answer.
    expect(resolveWsEndpoint("https://warp.example/http://x", "/t")).toBe("wss://warp.example/ws://x/t");
  });
});

describe("what sharing a session decides", () => {
  it.each(golden.commands)("$name", (record) => {
    const plan = planShare(
      {
        server: record.server,
        token: "t",
        displayName: "d",
        attach: record.attach,
        ...(record.cmd === null ? {} : { cmd: record.cmd }),
      },
      record.tunnel_info,
      environmentFor({}),
    );
    if (record.exit_code !== null) {
      expect(plan.ok).toBe(false);
      expect(plan.ok === false && plan.exitCode).toBe(record.exit_code);
      expect(plan.ok === false && `${plan.error}\n`).toBe(record.stderr);
      return;
    }
    expect(plan.ok).toBe(true);
    if (plan.ok) {
      expect(plan.wsEndpoint).toBe(record.ran.ws_endpoint);
      expect(plan.workerToken).toBe(record.ran.worker_token);
      expect(plan.attach).toBe(record.ran.attach);
      expect(`${plan.output.join("\n")}\n`).toBe(record.stdout);
    }
  });

  it("prints the two urls the caller needs, and says which is which", () => {
    // One is for watching and one is for typing; handing over the wrong one
    // hands over control of the terminal.
    const plan = planShare(
      { server: "https://warp.example" },
      golden.commands[0]?.tunnel_info ?? {},
      environmentFor({}),
    );
    expect(plan.ok).toBe(true);
    if (plan.ok) {
      expect(plan.output.some((line) => line.includes("View:"))).toBe(true);
      expect(plan.output.some((line) => line.includes("Control:"))).toBe(true);
    }
  });

  it("refuses an answer with nowhere to connect to", () => {
    // And refuses before printing, so it never advertises a share that was
    // never established.
    for (const info of [{}, { ws_endpoint: "" }, { ws_endpoint: 42 }, { share_url: "https://x" }]) {
      const plan = planShare({ server: "https://warp.example" }, info, environmentFor({}));
      expect(plan).toEqual({ ok: false, error: "error: server response missing ws_endpoint", exitCode: 1 });
    }
  });

  it("prints an empty url rather than the word undefined", () => {
    // A server that answered without one is a server bug; printing
    // "undefined" as a URL would look like a URL.
    const plan = planShare({ server: "https://x" }, { ws_endpoint: "/t" }, environmentFor({}));
    expect(plan.ok).toBe(true);
    if (plan.ok) {
      expect(plan.output).toContain("  View:    ");
      expect(plan.workerToken).toBe("");
    }
  });
});

describe("carrying bytes both ways", () => {
  /** What one side of a bridge has to say. Its end waits until the other has said all. */
  class Script {
    readonly #kind: string;
    readonly #items: Array<string | null>;
    readonly #log: Array<Array<unknown>>;
    #spent: () => void = () => undefined;
    readonly spent = new Promise<void>((resolve) => {
      this.#spent = resolve;
    });
    other: Script = this;

    constructor(kind: string, items: ReadonlyArray<string | null>, log: Array<Array<unknown>>) {
      this.#kind = kind;
      this.#items = [...items];
      this.#log = log;
    }

    async next(...more: unknown[]): Promise<string> {
      if (this.#items.length === 0 || this.#items[0] === "" || this.#items[0] === null) {
        this.#spent();
        await this.other.spent;
      }
      const value = this.#items.shift();
      if (value === undefined) {
        return await new Promise<never>(() => undefined);
      }
      this.#log.push([this.#kind, ...more, value]);
      if (value === null) {
        throw Object.assign(new Error("it went away"), { code: "EIO" });
      }
      return value;
    }
  }

  /** Both sides of a bridge, and what crosses it. */
  function scripted(reads: ReadonlyArray<string | null>, receives: ReadonlyArray<string | null>) {
    const log: Array<Array<unknown>> = [];
    const terminal = new Script("read", reads, log);
    const tunnel = new Script("recv", receives, log);
    terminal.other = tunnel;
    tunnel.other = terminal;
    const source: BridgeSource = {
      read: async (size) => new TextEncoder().encode(await terminal.next(size)),
      write: async (data) => void log.push(["write", new TextDecoder().decode(data)]),
      writeLocal: async (data) => void log.push(["write_local", new TextDecoder().decode(data)]),
    };
    const send = async (frame: Uint8Array) => void log.push(["send", Buffer.from(frame).toString("hex")]);
    const receive = async () => Buffer.from(await tunnel.next(), "hex");
    return { log, source, send, receive };
  }

  /** The events of one direction, in order. How the two take turns is no matter. */
  function direction(log: Array<Array<unknown>>, kinds: string[]): Array<Array<unknown>> {
    return log.filter(([kind]) => kinds.includes(kind as string));
  }

  it.each(golden.bridges)("$name", async (record) => {
    const { log, source, send, receive } = scripted(record.reads, record.receives);
    expect(await bridgeLoop(source, send, receive, { isAttach: record.is_attach })).toBe(record.lost);
    for (const kinds of [
      ["read", "send"],
      ["recv", "write", "write_local"],
    ]) {
      expect(direction(log, kinds)).toEqual(direction(record.log, kinds));
    }
  });

  it("asks for the same bite the reference asks for", () => {
    expect(READ_SIZE).toBe(4096);
  });

  it("ends with the socket when nothing can be sent to it", async () => {
    const { source, receive } = scripted(["a"], []);
    const gone = async () => {
      throw Object.assign(new Error("closed"), { code: "ECONNRESET" });
    };
    expect(await bridgeLoop(source, gone, receive)).toBe(true);
  });

  it("goes on with the output of a program that takes nothing more", async () => {
    const { log, source, send, receive } = scripted(["last words", ""], ["010061"]);
    source.write = async () => {
      throw Object.assign(new Error("closed"), { code: "EIO" });
    };
    expect(await bridgeLoop(source, send, receive)).toBe(false);
    expect(direction(log, ["send"])).toEqual([["send", `0100${Buffer.from("last words").toString("hex")}`]]);
  });

  it("types nothing once it is over", async () => {
    const { log, source, send } = scripted([""], []);
    let deliver: (message: Uint8Array) => void = () => undefined;
    const messages = [new Promise<Uint8Array>((resolve) => (deliver = resolve)), Promise.resolve(new Uint8Array())];
    source.read = async () => new Uint8Array();
    expect(await bridgeLoop(source, send, () => messages.shift() as Promise<Uint8Array>)).toBe(false);
    deliver(encodeFrame(CHANNEL_DATA, Buffer.from("late")));
    await vi.waitFor(() => expect(messages).toEqual([]));
    expect(log).toEqual([]);
  });

  const faults: Array<[string, unknown]> = [
    ["a bug", new TypeError("a bug in the caller")],
    ["a thrown non-error", "not an error"],
    // The reference catches exceptions, not shapes.
    ["something that merely carries a code", { code: "EIO", message: "not an error" }],
  ];
  it.each(faults)("lets %s through, from either side, rather than ending quietly", async (_name, fault) => {
    const failing = async () => {
      throw fault;
    };
    const { source, send, receive } = scripted([], []);
    await expect(bridgeLoop({ ...source, read: failing }, send, receive)).rejects.toBe(fault);
    await expect(bridgeLoop(source, send, failing)).rejects.toBe(fault);
  });
});

describe("until when the links are good", () => {
  const LINE = "  Whoever opens a link may stay until ";

  it.each([
    [1_800_000_000.5, "America/New_York", "2027-01-15 03:00 EST."],
    [1_815_000_000, "America/New_York", "2027-07-07 18:40 EDT."],
    [1_800_057_600, "UTC", "2027-01-16 00:00 UTC."],
    [0, "UTC", "1970-01-01 00:00 UTC."],
    [253_402_300_799, "UTC", "9999-12-31 23:59 UTC."],
  ])("is told for whoever reads it: %d in %s", (expires_at, zone, told) => {
    expect(howLong({ expires_at }, zone)).toEqual([LINE + told]);
  });

  it("is told by the clock of this machine unless a zone is named", () => {
    const { timeZone } = Intl.DateTimeFormat().resolvedOptions();
    expect(howLong({ expires_at: 1_800_000_000 })).toEqual(howLong({ expires_at: 1_800_000_000 }, timeZone));
  });

  it.each([undefined, null, "soon", true, Number.NaN, Number.POSITIVE_INFINITY, 1e300, -1, 253_402_300_800])(
    "is not told when it is no time: %s",
    (expires_at) => {
      expect(howLong({ expires_at })).toEqual([]);
    },
  );
});
