//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The server as somebody starts it. */

import { once } from "node:events";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, describe, expect, it, onTestFinished } from "vitest";
import { WebSocket } from "ws";
import { ControlFrameDecoder, encodeControlFrame } from "../control-channel/index.ts";
import { replacePrivateFile } from "../file-io/index.ts";
import { DEV_TOKEN_PATH_ENV, devTokenPath } from "../server/dev-token-file.ts";
import { noTerminal } from "../testing/command.ts";
import { runUterm } from "./main.ts";
import { SERVER_USAGE, TEST_MODE_ENV, TEST_MODE_WARNING } from "./server.ts";

let directory: string;
let tokenPath: string;

beforeEach(() => {
  directory = mkdtempSync(join(tmpdir(), "uterm-server-"));
  tokenPath = join(directory, "cache", "token");
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
});

/** A server that was started, what it said, and how to stop it. */
function start(argv: string[], { config, env = {} }: { config?: string; env?: Record<string, string> } = {}) {
  const said: string[] = [];
  let stop!: () => void;
  const stopped = new Promise<void>((resolve) => {
    stop = resolve;
  });
  let ready!: () => void;
  const up = new Promise<void>((resolve) => {
    ready = resolve;
  });
  const args = [...argv];
  if (config !== undefined) {
    const path = join(directory, "server.toml");
    writeFileSync(path, config);
    args.push("--config", path);
  }
  const code = runUterm(["server", ...args], {
    env: { [DEV_TOKEN_PATH_ENV]: tokenPath, ...env },
    say: (line) => said.push(line),
    print: () => undefined,
    terminal: noTerminal,
    until: () => {
      ready();
      return stopped;
    },
  });
  const url = () => (said.find((line) => line.startsWith("uterm server listening on ")) as string).split(" ").at(-1);
  const end = () => {
    stop();
    return code;
  };
  return { said, up, url, code, end };
}

const CONFIG = `
[server]
port = 0

[[sessions]]
session_id = "demo"
`;

describe("uterm-ts server", () => {
  it("serves what the file says, until it is stopped", async () => {
    const server = start([], { config: CONFIG });
    await server.up;
    expect(server.said).toEqual([
      expect.stringMatching(/^uterm server listening on http:\/\/127\.0\.0\.1:\d+$/),
      `development token in ${tokenPath}`,
    ]);
    const token = readFileSync(tokenPath, "utf8");
    const headers = { Authorization: `Bearer ${token}` };
    const running = async () =>
      (await (await fetch(`${server.url()}/api/sessions/demo`, { headers })).json()) as object;
    await expect.poll(running).toMatchObject({ session_id: "demo", lifecycle_state: "running" });
    expect(await server.end()).toBe(0);
    await expect(fetch(`${server.url()}/healthz`)).rejects.toThrow();
  });

  it("goes where it is told to, whatever the file says", async () => {
    const server = start(["--port", "0", "--host", "localhost"], {
      config: `[server]\nport = 1\nhost = "192.0.2.1"\n`,
    });
    await server.up;
    expect(server.url()).toMatch(/^http:\/\/localhost:\d+$/);
    expect(await server.end()).toBe(0);
  });

  it("asks a WebSocket who it is, and says so where it does not", async () => {
    const closed = async (url: string | undefined) => {
      const socket = new WebSocket(`${(url as string).replace("http", "ws")}/ws/browser/demo/term`);
      const answer = await new Promise<string>((resolve) => {
        socket.on("error", () => resolve("refused"));
        socket.on("message", () => resolve("served"));
      });
      socket.terminate();
      return answer;
    };
    for (const value of ["", "true"]) {
      const server = start([], { config: CONFIG, env: { [TEST_MODE_ENV]: value } });
      await server.up;
      expect(await closed(server.url())).toBe("refused");
      expect(server.said).not.toContain(TEST_MODE_WARNING);
      await server.end();
    }
    const server = start([], { config: CONFIG, env: { [TEST_MODE_ENV]: "1" } });
    await server.up;
    expect(await closed(server.url())).toBe("served");
    expect(server.said).toContain(TEST_MODE_WARNING);
    await server.end();
  });

  it("serves the web interface of the frontend it is given, and starts without none it was promised", async () => {
    const frontend = join(directory, "frontend");
    mkdirSync(join(frontend, ".vite"), { recursive: true });
    writeFileSync(join(frontend, "hijack.html"), "");
    const without = start(["--frontend-dir", frontend], { config: CONFIG });
    expect(await without.code).toBe(1);
    const missing = `terminal.html, vnc.html, vite-manifest.json or ${join(".vite", "manifest.json")}`;
    expect(without.said).toEqual([`uterm-ts server: missing required frontend assets in ${frontend}: ${missing}`]);

    for (const name of ["terminal.html", "vnc.html", join(".vite", "manifest.json")]) {
      writeFileSync(join(frontend, name), "{}");
    }
    const server = start(["--frontend-dir", frontend], { config: CONFIG });
    await server.up;
    expect((await fetch(`${server.url()}/_terminal/vnc.html`)).status).toBe(200);
    expect((await fetch(`${server.url()}/app/`)).status).toBe(401);
    expect(await server.end()).toBe(0);
  });

  it("writes no token where it made none", async () => {
    const auth = `[auth]\nmode = "jwt"\njwt_algorithms = ["HS256"]\n`;
    const secrets = ["jwt_public_key_pem", "worker_bearer_token"].map((name) => `${name} = "${"k".repeat(40)}"\n`);
    const server = start([], { config: `[server]\nport = 0\n${auth}${secrets.join("")}` });
    await server.up;
    expect(server.said.length).toBe(1);
    await server.end();
  });

  it.each([
    [["--port", "x"], '--port must be a number from 0 to 65535, got "x"'],
    [["--port", "65536"], '--port must be a number from 0 to 65535, got "65536"'],
    [["--frontend"], "Unknown option '--frontend'"],
  ])("does not know what to make of %j", async (argv, why) => {
    const server = start(argv);
    expect(await server.code).toBe(2);
    expect(server.said).toEqual([expect.stringContaining(why), SERVER_USAGE]);
  });

  it.each([
    ["a file that is not there", ["--config", "/nowhere/server.toml"], "cannot read config /nowhere/server.toml"],
    ["an address that is not this machine's", ["--host", "192.0.2.1", "--port", "0"], "192.0.2.1"],
  ])("says why it does not start with %s", async (_name, argv, why) => {
    const server = start(argv);
    expect(await server.code).toBe(1);
    expect(server.said).toEqual([
      expect.stringMatching(new RegExp(`^uterm-ts server: .*${why.replaceAll(".", "\\.")}`)),
    ]);
  });

  it("does not start where somebody else listens", async () => {
    const other = createServer().listen(0, "127.0.0.1");
    await new Promise((resolve) => other.once("listening", resolve));
    onTestFinished(() => void other.close());
    const { port } = other.address() as { port: number };
    const server = start([], { config: `[server]\nport = ${port}\n` });
    expect(await server.code).toBe(1);
    expect(server.said).toEqual([expect.stringContaining("EADDRINUSE")]);
  });

  it("does not go on without a place for its token", async () => {
    writeFileSync(join(directory, "cache"), "a file");
    const server = start([], { config: CONFIG });
    expect(await server.code).toBe(1);
    expect(server.said.at(-1)).toMatch(/^uterm-ts server: E/);
    await expect(fetch(`${server.url()}/healthz`)).rejects.toThrow();
  });
});

/** What the browser suites do to a server, over real sockets from the first request to the last. */
describe("the life of a session", () => {
  const WORKER = "w".repeat(40);

  /** A server, and somebody who may do everything on it. */
  async function served() {
    const config = `[auth]\nmode = "dev_token"\nworker_bearer_token = "${WORKER}"\n${CONFIG}`;
    const server = start([], { config });
    await server.up;
    onTestFinished(async () => void (await server.end()));
    const headers = { Authorization: `Bearer ${readFileSync(tokenPath, "utf8")}`, "Content-Type": "application/json" };
    const ask = async (method: string, path: string, body?: object) => {
      const init = { method, headers, ...(body !== undefined && { body: JSON.stringify(body) }) };
      const answer = await fetch(`${server.url()}${path}`, init);
      return { status: answer.status, body: (await answer.json()) as Record<string, unknown> };
    };
    /** A WebSocket, every frame it was sent, and its raw text. */
    const dial = async (path: string, authorization = headers.Authorization) => {
      const socket = new WebSocket(`${(server.url() as string).replace("http", "ws")}${path}`, {
        headers: { Authorization: authorization },
      });
      const frames: Record<string, unknown>[] = [];
      let text = "";
      const decoder = new ControlFrameDecoder();
      socket.on("message", (data) => {
        for (const chunk of decoder.feed(String(data))) {
          if (chunk.kind === "data") {
            text += chunk.data;
          } else {
            frames.push(chunk.control);
          }
        }
      });
      await once(socket, "open");
      onTestFinished(() => socket.terminate());
      const say = (frame: Record<string, unknown>) => socket.send(encodeControlFrame(frame));
      const types = () => frames.map((frame) => frame.type);
      return { socket, frames, types, say, text: () => text };
    };
    return { ask, dial };
  }

  it("is created, started, watched, held, stopped and removed", async () => {
    const { ask, dial } = await served();
    const path = "/api/sessions/fixture";
    const config = { session_id: "fixture", connector_type: "shell", input_mode: "hijack", auto_start: false };
    expect(await ask("POST", "/api/sessions", config)).toMatchObject({ status: 200, body: { session_id: "fixture" } });
    expect((await ask("GET", path)).body).toMatchObject({ lifecycle_state: "stopped", connected: false });

    const browser = await dial("/ws/browser/fixture/term");
    await expect.poll(() => browser.frames[0]).toMatchObject({ type: "hello", role: "admin", worker_online: false });
    expect((await ask("POST", `${path}/connect`)).status).toBe(200);
    await expect.poll(async () => (await ask("GET", path)).body.lifecycle_state).toBe("running");
    await expect.poll(browser.types).toContain("worker_connected");

    browser.say({ type: "hijack_request" });
    await expect
      .poll(() => browser.frames.findLast((one) => one.type === "hijack_state"))
      .toMatchObject({ owner: "me" });
    browser.say({ type: "input", data: "held by me\r" });
    await expect.poll(async () => JSON.stringify(await ask("GET", `${path}/snapshot`))).toContain("held by me");

    expect((await ask("POST", `${path}/disconnect`)).status).toBe(200);
    await expect.poll(browser.types).toContain("worker_disconnected");
    expect((await ask("GET", path)).body).toMatchObject({ lifecycle_state: "stopped", connected: false });
    expect((await ask("DELETE", path)).status).toBe(200);
    expect((await ask("GET", path)).status).toBe(404);
  });

  it("belongs to a worker elsewhere, for as long as that is there", async () => {
    const { dial } = await served();
    const browser = await dial("/ws/browser/far/term");
    const worker = await dial("/ws/worker/far/term", `Bearer ${WORKER}`);
    await expect.poll(browser.types).toContain("worker_connected");
    worker.say({ type: "worker_hello", input_mode: "open" });
    worker.socket.send("from afar");
    await expect.poll(browser.text).toContain("from afar");
    browser.say({ type: "input", data: "typed" });
    await expect.poll(() => worker.text() + JSON.stringify(worker.frames)).toContain("typed");
    worker.socket.close();
    await expect.poll(browser.types).toContain("worker_disconnected");

    // The same name again, by a worker that came back.
    const again = await dial("/ws/worker/far/term", `Bearer ${WORKER}`);
    await expect.poll(() => browser.types().filter((type) => type === "worker_connected").length).toBe(2);
    again.socket.send("back");
    await expect.poll(browser.text).toContain("back");
  });
});

describe("the file of the development token", () => {
  it("is in the user's cache, unless the environment says otherwise", () => {
    expect(devTokenPath({})).toBe(join(homedir(), ".cache", "uterm", "dev_token"));
    expect(devTokenPath({ [DEV_TOKEN_PATH_ENV]: "" })).toBe(devTokenPath({}));
    expect(devTokenPath({ [DEV_TOKEN_PATH_ENV]: "/t" })).toBe("/t");
  });

  it("is for nobody else, whatever was there before", () => {
    const [kept, link] = [join(directory, "kept"), join(directory, "link")];
    writeFileSync(kept, "kept", { mode: 0o644 });
    symlinkSync(kept, link);
    replacePrivateFile(link, "token");
    replacePrivateFile(kept.replace("kept", "loose"), "token");
    expect([readFileSync(kept, "utf8"), readFileSync(link, "utf8")]).toEqual(["kept", "token"]);
    expect(statSync(link).mode & 0o777).toBe(0o600);
  });

  it("leaves nothing beside it when it cannot be written", () => {
    const taken = join(directory, "taken");
    mkdirSync(join(taken, "full"), { recursive: true });
    expect(() => replacePrivateFile(taken, "token")).toThrow();
    expect(statSync(taken).isDirectory()).toBe(true);
    expect(readdirSync(directory)).toEqual(["taken"]);
  });
});
