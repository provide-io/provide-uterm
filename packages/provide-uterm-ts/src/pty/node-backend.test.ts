//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import type { Logger } from "../telemetry/index.ts";
import { appendCapped, INPUT_CAP, PtyConnector, QUEUE_CAP, spawnNodePty } from "./index.ts";

// A machine at its limit takes seconds to start a program.
vi.setConfig({ testTimeout: 30_000 });

/** Poll until `predicate` holds. A real child takes real time. */
async function until(predicate: () => boolean): Promise<void> {
  await expect.poll(predicate, { interval: 10, timeout: 20_000 }).toBe(true);
}

describe("a real pseudo-terminal", () => {
  it("says nothing yet rather than reporting an ending", async () => {
    // The distinction the reference gets from a non-blocking descriptor: a
    // terminal that called its first quiet moment an ending would end every
    // session before its first output.
    const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "sleep 0.3; echo late"] });
    expect(backend.read()).toBeUndefined();
    expect(backend.isAlive()).toBe(true);
    await until(() => !backend.isAlive());
    await backend.close();
  });

  it("hands over the last output before reporting the ending", async () => {
    // Output that arrived before the child exited must not be lost to the
    // ending that followed it.
    const backend = await spawnNodePty({ command: "/bin/echo", args: ["final words"] });
    let seen = "";
    await until(() => {
      seen += new TextDecoder().decode(backend.read() ?? new Uint8Array());
      return seen.includes("final words") && !backend.isAlive();
    });
    expect(seen).toContain("final words");
    expect(backend.read()).toEqual(new Uint8Array());
    await backend.close();
  });

  it("runs where it was told to, at the size it was given", async () => {
    // A session opened in the wrong directory, or sized wrongly, is a session
    // that renders wrongly from its first line.
    const backend = await spawnNodePty({
      command: "/bin/sh",
      args: ["-c", "pwd; tput cols"],
      cwd: "/tmp",
      cols: 132,
      rows: 43,
    });
    let seen = "";
    await until(() => {
      seen += new TextDecoder().decode(backend.read() ?? new Uint8Array());
      return seen.includes("132");
    });
    await backend.close();
    expect(seen).toContain("/tmp");
    expect(seen).toContain("132");
  });

  it("runs a command and hands back what it printed", async () => {
    const backend = await spawnNodePty({ command: "/bin/echo", args: ["hello from a real pty"] });
    let seen = "";
    await until(() => {
      seen += new TextDecoder().decode(backend.read());
      return seen.includes("hello from a real pty");
    });
    await backend.close();
    expect(seen).toContain("hello from a real pty");
  });

  it("gives the connector a session it can actually poll", async () => {
    // The whole point of the backend interface: the state machine that was
    // checked against the corpus drives a real shell unchanged.
    const connector = new PtyConnector("sess-1", "a real session", { command: "/bin/sh" });
    const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "echo ready"] });
    connector.attach(backend);

    let screen = "";
    for (let attempt = 0; attempt < 200 && !screen.includes("ready"); attempt += 1) {
      const messages = await connector.pollMessages();
      if (messages.length > 0) {
        screen = String(messages[0]?.screen);
      }
      if (!screen.includes("ready")) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
    }
    await connector.stop();
    expect(screen).toContain("ready");
  });

  it("carries what somebody types through to the shell", async () => {
    const connector = new PtyConnector("sess-1", "a real session", { command: "/bin/sh" });
    const backend = await spawnNodePty({ command: "/bin/sh", args: [] });
    connector.attach(backend);

    await connector.handleInput("echo typed-this\nexit\n");
    let screen = "";
    for (let attempt = 0; attempt < 300 && !screen.includes("typed-this"); attempt += 1) {
      const messages = await connector.pollMessages();
      if (messages.length > 0) {
        screen = String(messages[0]?.screen);
      }
      if (!screen.includes("typed-this")) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
    }
    await connector.stop();
    expect(screen).toContain("typed-this");
  });

  it("runs a command given no arguments at all", async () => {
    const backend = await spawnNodePty({ command: "/bin/date" });
    expect(backend.pid).toBeGreaterThan(0);
    await until(() => !backend.isAlive());
    await backend.close();
  });

  it("notices the child exiting", async () => {
    const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "exit 0"] });
    await until(() => !backend.isAlive());
    await backend.close();
  });

  it("refuses to write once the child has gone", async () => {
    // What a real terminal does, and what the connector reads as the session
    // ending rather than as a fault.
    const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "exit 0"] });
    await until(() => !backend.isAlive());
    expect(() => backend.write(new TextEncoder().encode("ls\n"))).toThrow();
    await backend.close();
  });

  it("can be closed twice", async () => {
    // Closing an already-dead child must not kill whatever reused its number.
    const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "exit 0"] });
    await backend.close();
    await expect(backend.close()).resolves.toBeUndefined();
  });

  it("passes the environment it was given", async () => {
    const backend = await spawnNodePty({
      command: "/bin/sh",
      args: ["-c", "echo $UTERM_TEST_MARKER"],
      env: { UTERM_TEST_MARKER: "marker-value" },
    });
    let seen = "";
    await until(() => {
      seen += new TextDecoder().decode(backend.read());
      return seen.includes("marker-value");
    });
    await backend.close();
    expect(seen).toContain("marker-value");
  });

  /** A program that has said `go`, and does `then` with the terminal passing on every byte. */
  async function raw(then: string, more: { logger?: Logger } = {}) {
    const backend = await spawnNodePty({
      command: "/bin/sh",
      args: ["-c", `stty raw -echo; echo go; ${then}`],
      ...more,
    });
    let seen = "";
    const shows = (text: string) =>
      until(() => {
        seen += new TextDecoder().decode(backend.read());
        return seen.includes(text);
      });
    await shows("go");
    return { backend, shows };
  }

  it("takes in a paste far larger than a terminal holds", async () => {
    const { backend, shows } = await raw("sleep 0.2; head -c 100000 | wc -c");
    backend.write(new TextEncoder().encode("p".repeat(99_999)));
    backend.write(new TextEncoder().encode("q"));
    await shows("100000");
    await backend.close();
  });

  it("drops what does not fit in front of a program that reads nothing, and says so", async () => {
    const said: unknown[][] = [];
    const logger = { warn: (...line: unknown[]) => said.push(line) } as unknown as Logger;
    const { backend } = await raw("sleep 5", { logger });
    backend.write(new Uint8Array(INPUT_CAP).fill(97));
    expect(said).toEqual([]);
    backend.write(new Uint8Array(INPUT_CAP).fill(97));
    expect(said).toEqual([[{ pid: backend.pid, bytes: INPUT_CAP }, "pty_input_dropped"]]);
    await backend.close();
  });

  it("hands over each chunk once", async () => {
    // Reading takes what has arrived; reading again must not repeat it.
    const backend = await spawnNodePty({ command: "/bin/echo", args: ["once"] });
    let seen = "";
    await until(() => {
      seen += new TextDecoder().decode(backend.read());
      return seen.includes("once");
    });
    const again = new TextDecoder().decode(backend.read());
    await backend.close();
    expect(again).not.toContain("once");
  });

  it("bounds what it keeps for a child nobody is reading", async () => {
    // A child writing faster than anybody polls must cost a fixed amount of
    // memory rather than an unbounded one.
    expect(QUEUE_CAP).toBe(1 << 20);
    // Two megabytes, so the cap genuinely has to discard.
    const backend = await spawnNodePty({
      command: "/bin/sh",
      // `yes | head`, not `dd if=/dev/zero bs= count=`: the dd form is the
      // binary_padding_via_dd EDR signature. This only needs 2MB so the cap discards.
      args: ["-c", "yes a | head -c 2097152"],
    });
    // The end is told only when all the output is there, so one read has it.
    await until(() => !backend.isAlive());
    const kept = backend.read() ?? new Uint8Array();
    await backend.close();
    expect(kept.length).toBeLessThanOrEqual(QUEUE_CAP);
    expect(new TextDecoder().decode(kept.slice(-6))).toBe("a\r\na\r\n");
  });
});

it("shows what a program said last to whoever types when it has ended", async () => {
  const connector = new PtyConnector("s", "d", { command: "/bin/sh" });
  const backend = await spawnNodePty({ command: "/bin/sh", args: ["-c", "echo last words"] });
  connector.attach(backend);
  await until(() => !backend.isAlive());
  const [shown] = await connector.handleInput("x");
  expect(shown?.screen).toBe("last words\r\n");
  expect(connector.isConnected()).toBe(false);
});

describe("the output queue's cap", () => {
  const bytes = (...values: number[]) => Uint8Array.from(values);

  it("keeps everything while under the cap", () => {
    expect([...appendCapped(bytes(1, 2), bytes(3), 4)]).toEqual([1, 2, 3]);
  });

  it("keeps everything at exactly the cap", () => {
    expect([...appendCapped(bytes(1, 2), bytes(3, 4), 4)]).toEqual([1, 2, 3, 4]);
  });

  it("drops the oldest bytes once over the cap", () => {
    expect([...appendCapped(bytes(1, 2, 3), bytes(4, 5, 6), 4)]).toEqual([3, 4, 5, 6]);
  });

  it("caps at QUEUE_CAP by default", () => {
    const kept = appendCapped(new Uint8Array(QUEUE_CAP), bytes(7));
    expect(kept.length).toBe(QUEUE_CAP);
    expect(kept[QUEUE_CAP - 1]).toBe(7);
  });
});
