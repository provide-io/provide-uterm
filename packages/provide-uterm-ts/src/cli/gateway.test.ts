//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts gateway`: the keys of an SSH gateway, and running one. */

import { once } from "node:events";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { type AddressInfo, connect } from "node:net";
import { join } from "node:path";
import { describe, expect, it, onTestFinished } from "vitest";
import { createKeys, HOST_KEY_FILE, loadKeys, PASS_KEY_FILE } from "../gateway/key-files.ts";
import { parseTomlDocument, validateServerConfig } from "../serverconfig/index.ts";
import { startCommand } from "../testing/command.ts";
import { scratch } from "../testing/live-gateway.ts";
import { INIT_USAGE, RUN_USAGE } from "./gateway.ts";

/** What a command says that ends by itself. */
async function run(...argv: string[]) {
  const command = startCommand(["gateway", ...argv]);
  return { code: await command.code, said: command.said.join("\n"), printed: command.printed.join("\n") };
}

describe("uterm-ts gateway init", () => {
  it("says what the server and the clients have to know", async () => {
    const directory = join(scratch(), "office");
    const { code, said, printed } = await run("init", directory);
    const keys = loadKeys(directory);
    expect([code, said]).toEqual([0, ""]);
    expect(printed).toBe(
      [
        `The keys are in ${directory}. Keep them where nobody else can read them.`,
        "",
        "Lines for the configuration of the server:",
        "",
        "[[auth.gateways]]",
        'id = "office"',
        'public_key = """',
        `${keys.publicPem}"""`,
        "",
        `The fingerprint of the host key, for people who connect: ${keys.hostKeyFingerprint}`,
        "The same for a known_hosts, after the name of the host:",
        keys.hostKeyLine,
      ].join("\n"),
    );
    // And the server takes it.
    const lines = printed.slice(printed.indexOf("[[auth.gateways]]"), printed.indexOf("The fingerprint of"));
    const document = parseTomlDocument(lines);
    expect(document).toEqual({ auth: { gateways: [{ id: "office", public_key: keys.publicPem }] } });
    expect(validateServerConfig(document)).toEqual([]);
    for (const name of [PASS_KEY_FILE, HOST_KEY_FILE]) {
      expect(printed).not.toContain(readFileSync(join(directory, name), "utf8").split("\n")[1]);
    }
  });

  it("gives a plain id where the directory names none", async () => {
    expect((await run("init", join(scratch(), "My Keys"))).printed).toContain('\nid = "gateway"\n');
  });

  it("overwrites nothing", async () => {
    const directory = join(scratch(), "office");
    const before = createKeys(directory).publicPem;
    expect(await run("init", directory)).toEqual({
      code: 1,
      said: `uterm-ts gateway: ${join(directory, PASS_KEY_FILE)} is there already, and stays as it is`,
      printed: "",
    });
    expect(loadKeys(directory).publicPem).toBe(before);
  });

  it("says why it cannot write", async () => {
    const file = join(scratch(), "file");
    writeFileSync(file, "");
    expect((await run("init", join(file, "x"))).said).toContain("ENOTDIR");
  });
});

describe("uterm-ts gateway", () => {
  it.each([
    [[], "an action is needed: init or run"],
    [["stop"], "an action is needed: init or run"],
    [["init"], "one DIR is needed"],
    [["init", "a", "b"], "one DIR is needed"],
    [["run"], "--server is needed"],
    [["run", "--server", "https://h"], "--id is needed"],
    [["run", "--server", "https://h", "--id", "office"], "--keys is needed"],
    [["run", "--server", "https://h", "--id", "office", "--keys", "x", "--port", "x"], "--port"],
    [["run", "--listen"], "--listen"],
  ])("needs what it needs: %j", async (argv, why) => {
    const { code, said, printed } = await run(...argv);
    expect([code, printed]).toEqual([2, ""]);
    expect(said).toContain(why);
    // An action shows what it takes itself, and nothing else.
    expect([said.includes(INIT_USAGE), said.includes(RUN_USAGE.replace(/^usage: /, ""))]).toEqual([
      argv[0] !== "run",
      argv[0] !== "init",
    ]);
  });
});

describe("uterm-ts gateway run", () => {
  it.each([
    [{ server: "http://uterm.example.com" }, "must be https"],
    [{ id: "Office" }, "a gateway's id is"],
    [{ ca: "missing.pem" }, "ENOENT"],
    [{ keys: "missing" }, "ENOENT"],
  ])("says what is wrong before it begins: %j", async (changed, why) => {
    const keys = join(scratch(), "office");
    createKeys(keys);
    const options = { server: "https://uterm.example.com", id: "office", keys, ...changed };
    const { code, said } = await run("run", ...Object.entries(options).map(([name, value]) => `--${name}=${value}`));
    expect(code).toBe(1);
    expect(said).toContain(why);
  });

  it("says that the server has no SSH login, and does not begin", async () => {
    const asked: unknown[] = [];
    const server = createServer(({ method, url }, answer) => {
      asked.push([method, url]);
      answer.writeHead(404).end("not found");
    });
    server.listen(0, "localhost");
    await once(server, "listening");
    onTestFinished(() => void server.close());
    const url = `http://localhost:${(server.address() as AddressInfo).port}/x`;
    const keys = join(scratch(), "office");
    createKeys(keys);
    expect(await run("run", "--server", url, "--id", "office", "--keys", keys, "--port", "0")).toEqual({
      code: 1,
      said: `uterm-ts gateway: ${url} has no SSH login`,
      printed: "",
    });
    expect(asked).toEqual([["POST", "/x/api/gateway/key"]]);
  });

  it.each(["127.0.0.1", "[::1]"])("lets people in until it is told to stop, at %s", async (bind) => {
    const keys = scratch();
    mkdirSync(keys, { recursive: true });
    const { hostKeyFingerprint } = createKeys(keys);
    const options = ["--id", "office", "--keys", keys, "--bind", bind, "--port", "0"];
    const command = startCommand(["gateway", "run", "--server", "http://localhost:9/x/", ...options]);
    await command.up;
    const port = Number(/:(\d+) {2}->/.exec(command.printed[0] as string)?.[1]);
    expect(command.printed).toEqual([
      `uterm gateway  ssh://${bind}:${port}  ->  http://localhost:9/x`,
      `host key  ${hostKeyFingerprint}`,
    ]);
    const call = () => connect(port, bind.replace(/[[\]]/g, ""));
    const [greeting] = await once(call(), "data");
    expect(greeting.toString()).toMatch(/^SSH-2\.0-/);
    expect(await command.stop()).toBe(0);
    await expect(once(call(), "connect")).rejects.toThrow("ECONNREFUSED");
  });
});
