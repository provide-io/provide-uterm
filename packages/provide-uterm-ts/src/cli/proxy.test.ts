//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A telnet host in a browser: the socket that leads to it, and the page that opens one. */

import { once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { type AddressInfo, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket } from "ws";
import { startCommand } from "../testing/command.ts";
import { HOST_WRITE_TIMEOUT_MS, PROXY_USAGE } from "./proxy.ts";

const MANIFEST = JSON.stringify({
  "terminal.html": { css: ["assets/page.css"] },
  "src/terminal.ts": { file: "assets/terminal-1.js" },
});

/** A host that takes connections, for as long as the test runs. */
async function telnetHost(): Promise<{ port: number; server: Server; calls: Socket[]; heard(): string }> {
  const calls: Socket[] = [];
  const heard: Buffer[] = [];
  const server = createServer((socket) => {
    socket.on("error", () => undefined);
    socket.on("data", (data: Buffer) => heard.push(data));
    calls.push(socket);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  onTestFinished(() => {
    for (const socket of calls) {
      socket.destroy();
    }
    server.close();
  });
  const { port } = server.address() as AddressInfo;
  return { port, server, calls, heard: () => Buffer.concat(heard).toString("latin1") };
}

/** A frontend directory with `files`. */
function frontend(files: Record<string, string>): string {
  const root = mkdtempSync(join(tmpdir(), "uterm-frontend-"));
  onTestFinished(() => rmSync(root, { recursive: true, force: true }));
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  return root;
}

/** Start a proxy to `remote`: where its socket and its page are. */
async function proxy(remote: number, ...more: string[]) {
  const command = startCommand(["proxy", "127.0.0.1", String(remote), "--port=0", "--bind=127.0.0.1", ...more]);
  await command.up;
  const [first, second] = command.printed as [string, string | undefined];
  const [shown, url] = first.split("  ->  ") as [string, string];
  expect(shown).toBe(`uterm proxy  telnet://127.0.0.1:${remote}`);
  return {
    ...command,
    url,
    page: second?.replace("  terminal   ", ""),
    base: new URL(url.replace("ws", "http")).origin,
  };
}

/** A browser on `url`: what it was sent, and how it was told goodbye. */
async function browser(url: string) {
  const socket = new WebSocket(url);
  const got: string[] = [];
  const closed = new Promise<number>((resolve) => {
    socket.once("close", (code) => resolve(code));
  });
  socket.on("message", (data: Buffer, binary) => got.push(binary ? "binary" : data.toString()));
  await once(socket, "open");
  onTestFinished(() => socket.terminate());
  return { socket, closed, text: () => got.join("") };
}

describe("uterm-ts proxy", () => {
  it("connects each browser to the host", async () => {
    const host = await telnetHost();
    const { url, stop } = await proxy(host.port, "--path", "/bbs");
    expect(new URL(url).pathname).toBe("/bbs");
    const first = await browser(url);
    await vi.waitFor(() => expect(host.calls).toHaveLength(1));
    // A character that comes in two pieces is one character.
    host.calls[0]?.write(Buffer.from([0xe2, 0x94]));
    await new Promise((resolve) => setTimeout(resolve, 20));
    host.calls[0]?.write(Buffer.from([0x80, ...Buffer.from(" login: ")]));
    await vi.waitFor(() => expect(first.text()).toBe("\u2500 login: "));
    first.socket.send("tim\u00e9\r");
    first.socket.send("");
    first.socket.send(Buffer.from([0x72, 0xe9]));
    await vi.waitFor(() => expect(host.heard()).toMatch(/tim\u00c3\u00a9\rr\u00e9$/));

    // Half a character is shown as one that is none, and the end is an end.
    host.calls[0]?.end(Buffer.from([0x21, 0xe2]));
    expect(await first.closed).toBe(1000);
    expect(first.text()).toBe("\u2500 login: !\ufffd");

    const second = await browser(url);
    await vi.waitFor(() => expect(host.calls).toHaveLength(2));
    const ended = once(host.calls[1] as Socket, "close");
    expect(await stop()).toBe(0);
    expect(await second.closed).toBe(1012);
    await ended;
  });

  it("hangs up on the host when the browser leaves", async () => {
    const host = await telnetHost();
    const { url } = await proxy(host.port);
    const { socket } = await browser(url);
    await vi.waitFor(() => expect(host.calls).toHaveLength(1));
    const ended = once(host.calls[0] as Socket, "close");
    socket.terminate();
    await ended;
  });

  /** A browser that has typed more than the host, which has stopped reading, has taken. */
  async function stuck() {
    const host = await telnetHost();
    const { url, stop } = await proxy(host.port);
    const { socket, closed } = await browser(url);
    await vi.waitFor(() => expect(host.calls).toHaveLength(1));
    const [call] = host.calls as [Socket];
    call.pause();
    for (let sent = 0; sent < 16; sent += 1) {
      socket.send("x".repeat(1_000_000));
    }
    // What the proxy has not passed on, it does not take either.
    let left = 0;
    do {
      left = socket.bufferedAmount;
      await new Promise((resolve) => setTimeout(resolve, 100));
    } while (socket.bufferedAmount !== left);
    expect(left).toBeGreaterThan(0);
    return { call, closed, stop };
  }

  it("ends for a browser that is still typing when the host goes away", async () => {
    const { call, closed } = await stuck();
    call.resetAndDestroy();
    expect(await closed).toBe(1000);
  });

  it("can be stopped while a host takes nothing", async () => {
    const { closed, stop } = await stuck();
    expect(await stop()).toBe(0);
    expect(await closed).toBe(1012);
  });

  it("gives a host up that takes nothing", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"], shouldAdvanceTime: true });
    onTestFinished(() => void vi.useRealTimers());
    const { closed } = await stuck();
    await vi.advanceTimersByTimeAsync(HOST_WRITE_TIMEOUT_MS);
    expect(await closed).toBe(1000);
  });

  it("tells the browser when nobody answers there", async () => {
    const host = await telnetHost();
    const { url } = await proxy(host.port);
    host.server.close();
    expect(await (await browser(url)).closed).toBe(1011);
  });

  it("serves the socket on its path, and nothing else", async () => {
    const { base } = await proxy(1);
    const answers = [];
    for (const [method, path] of [
      ["GET", "/"],
      ["GET", "/static/x.js"],
      ["GET", "/ws/terminal?x=1"],
    ] as const) {
      const answer = await fetch(base + path, { method });
      answers.push([answer.status, answer.headers.get("upgrade")]);
    }
    expect(answers).toEqual([
      [404, null],
      [404, null],
      [426, "websocket"],
    ]);
    const lost = new WebSocket(`${base.replace("http", "ws")}/other`);
    const [error] = (await once(lost, "error")) as [Error];
    expect(error.message).toContain("404");
  });

  it("has a page that opens a terminal on it, with its files and no others", async () => {
    const root = frontend({ "site/vanilla-manifest.json": MANIFEST, "site/assets/a b.js": "script", secret: "x" });
    const path = "/ws/</script>'\"&";
    const { page, base, url } = await proxy(1, "--path", path, "--frontend-dir", join(root, "site"));
    expect(page).toBe(`${base}/`);
    const answer = await fetch(page as string);
    expect([answer.status, answer.headers.get("content-type")]).toEqual([200, "text/html; charset=utf-8"]);
    const html = await answer.text();
    expect(html).toContain("<title>uterm \u2014 127.0.0.1:1</title>");
    expect(html).toContain("src='/static/assets/terminal-1.js'");
    expect(html).toContain(String.raw`"wsUrl": "/ws/\u003c/script>'\"&"`);
    // Where the browser goes with that is where the socket is.
    expect(await (await browser(new URL(path, url).href)).closed).toBe(1011);

    expect(await (await fetch(`${base}/static/assets/a%20b.js`)).text()).toBe("script");
    const head = await fetch(page as string, { method: "HEAD" });
    expect([head.status, await head.text()]).toEqual([200, ""]);
    for (const [method, other, status] of [
      ["GET", "/static/..%2fsecret", 404],
      ["GET", "/static/", 404],
      ["GET", "/assets/a%20b.js", 404],
      ["POST", "/", 405],
      ["POST", "/static/assets/a%20b.js", 405],
    ] as const) {
      expect([other, (await fetch(base + other, { method })).status]).toEqual([other, status]);
    }
  });

  it("is refused at once when it cannot work", async () => {
    const taken = await telnetHost();
    for (const [argv, line] of [
      [["h", "23", `--port=${taken.port}`, "--bind=[127.0.0.1]"], /EADDRINUSE/],
      [["h", "22", "--transport=ssh"], /takes no SSH credentials/],
      [["h", "23", "--frontend-dir", frontend({})], /no terminal page in /],
      [["h", "23", "--frontend-dir", frontend({ "vanilla-manifest.json": "{" })], /no terminal page in /],
    ] as const) {
      const { code, said, printed } = startCommand(["proxy", ...argv]);
      expect([await code, said.at(-1), printed]).toEqual([1, expect.stringMatching(line), []]);
    }
  });

  it.each<[string[], string]>([
    [["h"], "a HOST and its PORT are needed"],
    [["h", "1", "2"], "a HOST and its PORT are needed"],
    [["h", "0"], 'PORT must be a number from 1 to 65535, got "0"'],
    [["h", "1", "--port", "x"], '--port must be a number from 0 to 65535, got "x"'],
    [["h", "1", "--transport", "smoke"], '--transport must be telnet or ssh, got "smoke"'],
    ...["", "ws", "//h/x", "/a b", "/a?b", "/a#b", "/\u0007", "/\u00e9"].map(
      (path) => [["h", "1", `--path=${path}`], "--path must start with one / and have no query"] as [string[], string],
    ),
  ])("makes nothing of %j", async (argv, reason) => {
    const { code, said } = startCommand(["proxy", ...argv]);
    expect([await code, said]).toEqual([2, [expect.stringContaining(reason), PROXY_USAGE]]);
  });
});
