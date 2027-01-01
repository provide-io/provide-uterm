//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The command line, by its commands. */

import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { noTerminal } from "../testing/command.ts";
import { loadGolden } from "../testing/golden.ts";
import { VERIFY_USAGE } from "./audit.ts";
import { type Command, usageOf } from "./command.ts";
import { GATEWAY, INIT_USAGE, RUN_USAGE } from "./gateway.ts";
import { INSPECT_USAGE } from "./inspect-command.ts";
import { LISTEN_USAGE } from "./listen.ts";
import { COMMANDS, runUterm } from "./main.ts";
import { MANAGER } from "./manager.ts";
import { PROXY_USAGE } from "./proxy.ts";
import { SERVER_USAGE } from "./server.ts";
import { SHARE_USAGE } from "./share-command.ts";
import { shutdownSignal } from "./shutdown.ts";
import { SSH_KEY } from "./ssh-key.ts";
import { TUNNEL_COMMAND_USAGE } from "./tunnel-command.ts";
import { WATCH_USAGE } from "./watch-command.ts";
import { ATTACH, WORKER } from "./worker.ts";

const USAGES = [
  "usage: uterm-ts -V | --version",
  SERVER_USAGE,
  SHARE_USAGE,
  TUNNEL_COMMAND_USAGE,
  INSPECT_USAGE,
  WATCH_USAGE,
  usageOf(GATEWAY),
  usageOf(SSH_KEY),
  PROXY_USAGE,
  LISTEN_USAGE,
  VERIFY_USAGE,
  "usage: uterm-ts doctor [--port PORT] [--json]",
  "usage: uterm-ts mcp-config [--url URL] [--role viewer|operator|admin]",
  "usage: uterm-ts open [--url URL] [--token TOKEN] [--no-browser]",
  WORKER.usage,
  ATTACH.usage,
  MANAGER.usage,
];

describe("uterm-ts", () => {
  const runWith = async (env: Record<string, string>, ...argv: string[]) => {
    const said: string[] = [];
    const printed: string[] = [];
    const code = await runUterm(argv, {
      env,
      say: (line) => said.push(line),
      print: (line) => printed.push(line),
      terminal: noTerminal,
      until: async () => undefined,
    });
    return { code, said, printed };
  };

  const run = (...argv: string[]) => runWith({}, ...argv);

  it.each(["--version", "-V"])("reports the installed TypeScript version with %s", async (flag) => {
    const manifest = JSON.parse(readFileSync(new URL("../../package.json", import.meta.url), "utf8")) as { version: string };
    expect(await run(flag)).toEqual({ code: 0, said: [], printed: [`uterm ${manifest.version} (TypeScript)`] });
  });

  it("keeps local command configuration and failures on separate streams", async () => {
    const env = {
      UTERM_DEV_TOKEN_PATH: `${import.meta.filename}/missing`,
      UTERM_FRONTEND_DIR: import.meta.dirname,
    };
    const doctor = await runWith(env, "doctor", "--port=0", "--json");
    expect(doctor.code).toBe(0);
    expect(JSON.parse(doctor.printed[0] as string).checks[3]).toMatchObject({ name: "frontend", status: "WARN" });
    const open = await runWith(env, "open", "--no-browser");
    expect(open.code).toBe(1);
    expect(open.printed).toEqual([]);
    expect(open.said).toHaveLength(1);
    expect(open.said[0]).toContain("no dev token");
  });

  it("prints one JSON report for doctor", async () => {
    const result = await run("doctor", "--port", "0", "--json");
    expect(result.code).toBe(0);
    expect(result.said).toEqual([]);
    expect(result.printed).toHaveLength(1);
    expect(JSON.parse(result.printed[0] as string)).toMatchObject({ ok: true });
  });

  it.each([
    ["doctor", "--port="],
    ["doctor", "--port=1e3"],
    ["mcp-config", "--role=unknown"],
    ["open", "--token"],
  ])("reports usage for %s %s", async (command, argument) => {
    const result = await run(command, argument);
    expect(result.code).toBe(2);
    expect(result.said.at(-1)).toContain(`usage: uterm-ts ${command}`);
  });

  it.each([[[]], [["serve"]]])("has no command %j", async (argv) => {
    expect(await run(...argv)).toEqual({ code: 2, said: USAGES, printed: [] });
  });

  it.each(["--help", "-h"])("says how it is called when asked with %s", async (flag) => {
    expect(await run(flag)).toEqual({ code: 0, said: [], printed: USAGES });
    expect(await run("listen", "ws://h/", flag)).toEqual({ code: 0, said: [], printed: [LISTEN_USAGE] });
    // Behind the marker it is an argument like any other.
    expect((await run("listen", "--", "ws://h/", flag)).code).toBe(2);
  });

  it("shows of a group what its actions take, and of an action only what it takes itself", async () => {
    const both = `${INIT_USAGE}\n${RUN_USAGE.replace("usage:", "      ")}`;
    expect(await run("gateway", "-h")).toEqual({ code: 0, said: [], printed: [both] });
    expect(await run("gateway", "run", "-h")).toEqual({ code: 0, said: [], printed: [RUN_USAGE] });
    expect(await run("gateway")).toEqual({ code: 2, said: ["an action is needed: init or run", both], printed: [] });
    expect((await run("ssh-key", "list", "-h")).printed.join("\n")).not.toContain("--name");
  });

  it("hands a command what comes after it", async () => {
    const { code, said } = await run("server", "--port", "none");
    expect([code, said[0]]).toEqual([2, '--port must be a number from 0 to 65535, got "none"']);
  });
});

interface CommandLineGolden {
  commands: {
    command: string;
    arguments: {
      name: string;
      short: string | null;
      takes: "value" | "nothing" | "rest";
      required: boolean;
      default: string | null;
      choices: string[] | null;
    }[];
  }[];
  differences: { ports: string[]; command: string; name: string | null; why: string }[];
}

describe("what the reference takes", () => {
  const golden = loadGolden<CommandLineGolden>("commandline_golden.json");
  const besides = golden.differences.filter(({ ports }) => ports.includes("ts"));

  it("shares both root version flags with the reference", () => {
    expect(golden.commands.find(({ command }) => command === "")?.arguments).toEqual([
      { name: "--version", short: "-V", takes: "nothing", required: false, default: null, choices: null },
    ]);
  });
  const ours = new Map<string, Command>();
  for (const [name, one] of COMMANDS) {
    for (const [action, command] of "actions" in one ? one.actions : [["", one] as const]) {
      ours.set(`${name} ${action}`.trim(), command);
    }
  }

  it("is there under the same names, and nothing else is", () => {
    const all = golden.commands.map(({ command }) => command);
    // Those that others are below are the groups, and the program itself.
    const names = all.filter((name) => name !== "" && !all.some((other) => other.startsWith(`${name} `)));
    const more = besides.filter(({ name }) => name === null).map(({ command }) => command);
    expect([names.length, more.length]).toEqual([18, 1]);
    expect([...ours.keys()]).toEqual([...names, ...more]);
  });

  it.each(golden.commands.filter(({ command }) => ours.has(command)))("is taken by $command", (row) => {
    const { usage, options } = ours.get(row.command) as Command;
    const more = besides.flatMap(({ command, name }) => (command === row.command && name !== null ? [name] : []));
    const wanted = row.arguments.filter(({ name }) => name.startsWith("--"));
    const taken = Object.entries(options).map(([name, { type, short, default: usual }]) => ({
      name: `--${name}`,
      short: short === undefined ? null : `-${short}`,
      takes: type === "boolean" ? "nothing" : "value",
      default: typeof usual === "string" ? usual : null,
    }));
    const byName = (one: { name: string }, other: { name: string }) => (one.name < other.name ? -1 : 1);
    expect(taken.filter(({ name }) => !more.includes(name)).sort(byName)).toEqual(
      wanted.map(({ name, short, takes, default: usual }) => ({ name, short, takes, default: usual })).sort(byName),
    );
    expect(taken.map(({ name }) => name)).toEqual(expect.arrayContaining(more));

    // The usage says the rest: what is in brackets need not be given.
    const words = (text: string) => text.match(/--[a-z-]+|(?<=^|\s)[A-Z_]{2,}(?=\s|$)/g) ?? [];
    const line = usage.replace(`usage: uterm-ts ${row.command}`, "");
    const needed = line.replace(/\[[^\]]*\]/g, "").replace(/(--[a-z-]+) [A-Z]+/g, "$1");
    expect(words(needed)).toEqual(row.arguments.filter(({ required }) => required).map(({ name }) => name));
    for (const { name, choices } of row.arguments) {
      expect(line).toContain(choices === null ? name : `${name} ${choices.join("|")}`);
    }
    for (const name of more) {
      expect(line).toContain(name);
    }
  });
});

describe("a command that runs until it is stopped", () => {
  it.each(["SIGINT", "SIGTERM"])("is by %s, and leaves the next one alone", async (signal) => {
    const process = new EventEmitter();
    const stopped = shutdownSignal(process);
    process.emit(signal);
    await stopped;
    expect([process.listenerCount("SIGINT"), process.listenerCount("SIGTERM")]).toEqual([0, 0]);
  });
});
