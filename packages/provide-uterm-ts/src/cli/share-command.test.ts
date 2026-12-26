//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts share`: what viewers see and type, and how sharing ends. */

import { once } from "node:events";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import type { ReadStream, WriteStream } from "node:tty";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { startCommand } from "../testing/command.ts";
import { runs } from "../testing/processes.ts";
import { ANSWER, tunnelServer } from "../testing/tunnel-server.ts";
import { CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, CHANNEL_TCP, FLAG_EOF } from "../tunnel/index.ts";
import type { Console } from "./command.ts";
import { howLong } from "./share.ts";
import { SHARE_USAGE } from "./share-command.ts";

const ENV = { PATH: "/usr/bin:/bin", LOGNAME: "alice" };
/** A file there is none at: a token of whoever runs the tests is no part of them. */
const NO_TOKEN = "--token-file=/nowhere";

/** Share `argv` through a server. */
async function share(argv: string[], terminal?: Console) {
  const server = await tunnelServer();
  const command = startCommand(["share", "-s", server.url, NO_TOKEN, ...argv], ENV, terminal);
  return { server, command };
}

/** A terminal to start a command on. */
function started(isTTY = true) {
  const modes: boolean[] = [];
  const input = Object.assign(new PassThrough(), { isTTY, setRawMode: (raw: boolean) => modes.push(raw) });
  const output = new PassThrough();
  return {
    modes,
    typed: input,
    output,
    terminal: { input: input as unknown as ReadStream, output: output as unknown as WriteStream },
  };
}

describe("uterm-ts share", () => {
  it("shows viewers a program, and types what they type", async () => {
    const { server, command } = await share([
      "--display-name=mine",
      "--",
      "sh",
      "-c",
      'echo "tty? $(test -t 0 && echo yes)"; read x; echo "<$x>"; exit 3',
    ]);
    const tunnel = await server.tunnel();
    expect(tunnel.headers.authorization).toBe("Bearer worker-token");
    expect(server.asked[0]?.body).toEqual({ tunnel_type: "terminal", display_name: "mine" });
    expect(server.asked[0]?.headers).toMatchObject({ "user-agent": "uterm-share/1.0" });
    expect(server.asked[0]?.headers).not.toHaveProperty("authorization");
    await vi.waitFor(() => expect(tunnel.text(CHANNEL_DATA)).toContain("tty? yes"));
    expect(command.printed).toEqual([
      "Sharing terminal session...",
      `  View:    ${ANSWER.share_url}`,
      `  Control: ${ANSWER.control_url}`,
      ...howLong(ANSWER),
      "",
      "Connected. Press Ctrl+C to stop sharing.",
    ]);
    const closed = once(tunnel.ws, "close");
    tunnel.say(CHANNEL_CONTROL, "{}");
    tunnel.say(CHANNEL_TCP, "tcp\n");
    tunnel.say(CHANNEL_HTTP, '{"type":"http_action"}\n');
    tunnel.ws.send("text\n");
    tunnel.say(CHANNEL_DATA, "\x02x");
    tunnel.say(CHANNEL_DATA, "y\n");
    // It ends with its program, whatever that says of itself.
    expect(await command.code).toBe(0);
    expect(tunnel.text(CHANNEL_DATA)).toContain("<\x02xy>");
    expect(tunnel.frames.at(-1)).toMatchObject({ channel: CHANNEL_DATA, flags: FLAG_EOF });
    expect((await closed)[0]).toBe(1000);
  });

  it("ends the program when it is stopped", async () => {
    const { server, command } = await share(["cat"]);
    const tunnel = await server.tunnel();
    await vi.waitFor(() => expect(command.printed).toHaveLength(6));
    expect(await command.stop()).toBe(0);
    await vi.waitFor(() => expect(tunnel.frames.at(-1)?.flags).toBe(FLAG_EOF));
    expect(command.said).toEqual([]);
  });

  it("ends the program when the tunnel ends, and says so", async () => {
    const { server, command } = await share(["cat"]);
    (await server.tunnel()).ws.close(1000);
    expect(await command.code).toBe(1);
    expect(command.said).toEqual(["uterm-ts share: the server has ended the tunnel"]);
  });

  it.each([
    ["is stopped", 0, []],
    ["loses its server", 1, ["uterm-ts share: the server has ended the tunnel"]],
  ])("ends while nobody takes what a program shows, when it %s", async (how, code, said) => {
    const { server, command } = await share(["--", "sh", "-c", "echo $$; read go; exec cat /dev/zero"]);
    const tunnel = await server.tunnel();
    await vi.waitFor(() => expect(tunnel.text(CHANNEL_DATA)).toMatch(/^\d+\r\n/));
    const pid = Number.parseInt(tunnel.text(CHANNEL_DATA), 10);
    tunnel.say(CHANNEL_DATA, "go\n");
    await vi.waitFor(() => expect(tunnel.text(CHANNEL_DATA)).toContain("go"));
    tunnel.ws.pause();
    // Everything on the way is full by then, and the program waits.
    await new Promise((resolve) => setTimeout(resolve, 1000));
    expect(runs(pid)).toBe(true);
    if (how === "is stopped") {
      void command.stop();
    } else {
      tunnel.ws.terminate();
    }
    expect(await command.code).toBe(code);
    expect(command.said).toEqual(said);
    expect(runs(pid)).toBe(false);
  });

  it("ends with Ctrl-C though nobody takes what was typed", async () => {
    const { terminal, typed, modes } = started();
    const { server, command } = await share(["--attach"], terminal);
    const tunnel = await server.tunnel();
    await vi.waitFor(() => expect(modes).toEqual([true]));
    tunnel.ws.pause();
    // More than fits on the way, and less than has the keyboard wait.
    for (let size = 0; size < 1_400_000; size += 1 << 16) {
      typed.write(Buffer.alloc(1 << 16));
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    expect(typed.isPaused()).toBe(false);
    typed.write("\x03");
    expect(await command.code).toBe(0);
    expect(command.said).toEqual([]);
    expect(modes).toEqual([true, false]);
  });

  it("passes on why the server has ended it, without what a terminal would act on", async () => {
    const { server, command } = await share(["cat"]);
    (await server.tunnel()).ws.close(4410, " the token\x1b[2J is no good ");
    expect(await command.code).toBe(1);
    expect(command.said).toEqual(["uterm-ts share: the server has ended the tunnel: the token[2J is no good"]);
  });

  it("shares this terminal, until Ctrl-C", async () => {
    const { terminal, typed, output, modes } = started();
    const { server, command } = await share(["--attach"], terminal);
    const tunnel = await server.tunnel();
    await vi.waitFor(() => expect(modes).toEqual([true]));
    expect(server.asked[0]?.body.display_name).toMatch(/^alice@./);
    typed.write("typed");
    await vi.waitFor(() => expect(tunnel.text(CHANNEL_DATA)).toBe("typed"));
    tunnel.say(CHANNEL_DATA, "said");
    await vi.waitFor(() => expect(output.read()?.toString()).toBe("said"));
    typed.write("\x03");
    expect(await command.code).toBe(0);
    expect(modes).toEqual([true, false]);
  });

  it("asks for no tunnel when there is nothing to share", async () => {
    for (const [argv, why] of [
      [["--attach"], "uterm-ts share: standard input is no terminal"],
      [["nothing-like-it"], "uterm-ts share: cannot start nothing-like-it: no such program"],
    ] as const) {
      const { server, command } = await share([...argv], started(false).terminal);
      expect(await command.code).toBe(1);
      expect(command.said).toEqual([why]);
      expect(server.asked).toEqual([]);
    }
  });

  it("runs nothing when there is no tunnel", async () => {
    const root = mkdtempSync(join(tmpdir(), "uterm-share-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const { url } = await tunnelServer({ body: { ...ANSWER, ws_endpoint: "" } });
    const command = startCommand(["share", "-s", url, NO_TOKEN, "--", "touch", join(root, "ran")], ENV);
    expect(await command.code).toBe(1);
    expect(command.said).toEqual(["uterm-ts share: server response missing ws_endpoint"]);
    expect(command.printed).toEqual([]);
    expect(existsSync(join(root, "ran"))).toBe(false);
  });

  it("can be stopped before there is a tunnel", async () => {
    const { url, asked } = await tunnelServer("nothing");
    const command = startCommand(["share", "-s", url, NO_TOKEN, "cat"], ENV);
    await vi.waitFor(() => expect(asked).toHaveLength(1));
    expect(await command.stop()).toBe(0);
    expect(command.said).toEqual([]);
  });

  it("shows nothing of a server's that a terminal acts on, and needs no token of it", async () => {
    const { url, tunnel } = await tunnelServer({
      body: { ...ANSWER, share_url: "https://h/\x1b]0;x\x07", worker_token: undefined },
    });
    const command = startCommand(["share", "-s", url, NO_TOKEN, "cat"], ENV);
    expect((await tunnel()).headers).not.toHaveProperty("authorization");
    await vi.waitFor(() => expect(command.printed[1]).toBe("  View:    https://h/]0;x"));
  });

  it("shows the server the token it was given, or that of a file", async () => {
    const root = mkdtempSync(join(tmpdir(), "uterm-share-"));
    onTestFinished(() => rmSync(root, { recursive: true, force: true }));
    const file = join(root, "token");
    writeFileSync(file, " from-file\n");
    vi.stubEnv("HOME", root);
    onTestFinished(() => void vi.unstubAllEnvs());
    for (const [options, token] of [
      [["--token=given", `--token-file=${file}`], "given"],
      [[`--token-file=${file}`], "from-file"],
      [["--token-file=~/token"], "from-file"],
    ] as const) {
      const { url, asked } = await tunnelServer({ status: 500, body: "" });
      const command = startCommand(["share", "-s", url, ...options, "cat"], ENV);
      expect(await command.code).toBe(1);
      expect(asked[0]?.headers.authorization).toBe(`Bearer ${token}`);
    }
  });

  it.each([
    [[], "--server is needed"],
    [["--server="], "--server is needed"],
    [["-s", "http://h", "--attach", "cat"], "--attach shares this terminal and takes no command"],
  ] as [string[], string][])("cannot be called with %j", async (argv, why) => {
    const command = startCommand(["share", ...argv]);
    expect(await command.code).toBe(2);
    expect(command.said).toEqual([why, SHARE_USAGE]);
  });
});
