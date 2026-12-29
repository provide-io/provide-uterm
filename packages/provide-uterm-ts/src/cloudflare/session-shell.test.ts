//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The shell that a session has in its object: what it answers, how it starts and when it ends. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { KEPT_CHARS } from "../shell/kept-screen.ts";
import { BANNER, CLEAR_SCREEN, PROMPT } from "../shell/output.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, ORIGIN, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";
import { type DurableObjectNamespace, SHELL_DOWNLOAD_BYTES, SHELL_FRAME_CHARS } from "./index.ts";
import { SqliteStateStore } from "./store.ts";

const SHELL = "ushell-1";
const PATH = `/api/sessions/${SHELL}`;
const CTRL_C = "\x03";
const CYAN_NAME = (name: string) => `  \x1b[36m${name}\x1b[0m\r\n`;

/** What wrangler makes of the decoders' files. */
const compiled = vi.hoisted(() => async (file: string) => {
  const { readFile } = await import("node:fs/promises");
  const { createRequire } = await import("node:module");
  const code = await readFile(createRequire(import.meta.url).resolve(file));
  return { default: await WebAssembly.compile(code) };
});
vi.mock("@jsquash/jpeg/codec/dec/mozjpeg_dec.wasm", () => compiled("@jsquash/jpeg/codec/dec/mozjpeg_dec.wasm"));
vi.mock("@jsquash/webp/codec/dec/webp_dec.wasm", () => compiled("@jsquash/webp/codec/dec/webp_dec.wasm"));

/** The same JPEG, which says that it is of another size. */
function claiming(photo: Uint8Array, width: number, height: number): Uint8Array<ArrayBuffer> {
  const large = Buffer.from(photo);
  // The size is 5 bytes after the marker that begins the picture.
  const at = large.indexOf(Buffer.from([0xff, 0xc0])) + 5;
  large.writeUInt16BE(height, at);
  large.writeUInt16BE(width, at + 2);
  return Uint8Array.from(large);
}

let platformFetch: typeof fetch;
beforeEach(async () => {
  await stubWorkerd();
  platformFetch = fetch;
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** Have the web answer, beside the identity provider. */
function web(answer: (url: string, init?: RequestInit) => Promise<Response> | Response): void {
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) =>
    String(url).endsWith(".json") ? await platformFetch(url, init) : await answer(String(url), init),
  );
}

/** A session that is a shell, for an admin. */
class ShellDeployment extends Deployment {
  /** The objects of other sessions, by name. */
  readonly others = new Map<string, Deployment>();

  constructor(settings: Record<string, unknown> = {}) {
    super(SHELL, settings);
    this.kv.entries.clear();
    const namespace: DurableObjectNamespace = {
      idFromName: (name) => name,
      get: (id) => ({ fetch: (request) => this.#other(String(id)).runtime.fetch(request) }),
    };
    this.env.SESSION_RUNTIME ??= namespace;
  }

  #other(name: string): Deployment {
    if (name === SHELL) {
      return this;
    }
    const other = this.others.get(name) ?? new Deployment(name);
    this.others.set(name, other);
    return other;
  }

  async admin(): Promise<FakeSocket> {
    return await this.connect(`/ws/browser/${SHELL}/term`, { token: await tokenFor("admin-1", ["admin"]) });
  }

  /** Ask as an admin, and say what came back. */
  async told(method: string, path = PATH, body?: unknown): Promise<Record<string, unknown>> {
    const response = await this.ask(path, { method, body, token: await tokenFor("admin-1", ["admin"]) });
    return { status: response.status, ...((await response.json()) as object) };
  }

  /** Type a line, and say what was answered to it. */
  async run(socket: FakeSocket, line: string): Promise<string> {
    socket.take();
    await this.say(socket, `${line}\r`);
    await this.quiet();
    const shown = said(socket);
    expect(shown.startsWith(`${line}\r\n`)).toBe(true);
    return shown.slice(line.length + 2);
  }

  /** Wait until the shell has nothing more to say. */
  async quiet(): Promise<void> {
    for (let turn = 0; turn < 20; turn += 1) {
      await new Promise((resolve) => setImmediate(resolve));
      await this.ctx.settle();
    }
  }
}

/** What a browser was shown since it was last asked. */
const said = (socket: FakeSocket): string =>
  socket
    .take()
    .filter(({ type }) => type === "term")
    .map(({ data }) => data)
    .join("");

async function shell(settings: Record<string, unknown> = {}) {
  const app = new ShellDeployment(settings);
  const admin = await app.admin();
  await app.quiet();
  return { app, admin };
}

/** What stands on the screen of a browser on which `before` stood when it was last asked. */
const shownTo = (socket: FakeSocket, before = ""): string =>
  socket.take().reduce((screen, { type, screen: whole, data }) => {
    if (type === "snapshot") {
      return String(whole);
    }
    return type === "term" ? screen + data : screen;
  }, before);

const events = (app: Deployment) => app.store.listEventsSince(SHELL, 0, 1000);

describe("a session that is a shell", () => {
  it("greets the first who comes, who is told of a session that runs", async () => {
    const { app, admin } = await shell();
    const frames = admin.take();
    expect(frames.map(({ type }) => type)).toEqual(["hello", "hijack_state", "worker_connected", "term", "snapshot"]);
    expect(frames[0]).toMatchObject({ worker_online: true, input_mode: "open" });
    expect(frames[3]?.data).toBe(BANNER + PROMPT);
    expect(await app.told("GET")).toMatchObject({ connected: true, lifecycle_state: "running", input_mode: "open" });
    expect(app.kv.session(SHELL)).toMatchObject({ connected: true, input_mode: "open" });
    expect(app.ctx.alarmAt).toBeGreaterThan(Date.now());
  });

  const { modes } = loadGolden<{ modes: { configured: string; set_before: string | null; welcome: string }[] }>(
    "ushellscreen_golden.json",
  );
  it.each(modes)(
    "keeps $configured with $set_before set before joining",
    async ({ configured, set_before, welcome }) => {
      const app = new ShellDeployment();
      const entry = { visibility: "private", connector_type: "ushell", input_mode: configured };
      app.register(entry, SHELL);
      if (set_before !== null) {
        expect(await app.told("POST", `${PATH}/mode`, { input_mode: set_before })).toMatchObject({ status: 200 });
      }
      for (let i = 0; i < 2; i++) {
        const browser = await app.admin();
        await app.quiet();
        expect(browser.take()[0]).toMatchObject({ type: "hello", input_mode: welcome });
        expect(app.kv.session(SHELL)).toMatchObject({ input_mode: welcome });
        await app.hangUp(browser);
        app.evict();
        app.register(entry, SHELL);
      }
    },
  );

  it("can be held and has nothing to step, which harms nobody", async () => {
    const { app } = await shell();
    await app.told("POST", `${PATH}/mode`, { input_mode: "hijack" });
    const { hijack_id: id } = await app.told("POST", `/worker/${SHELL}/hijack/acquire`, {});
    expect(await app.told("POST", `/worker/${SHELL}/hijack/${id}/step`, {})).toMatchObject({ status: 200 });
  });

  it("shows the next one the screen, and has both of them type", async () => {
    const { app, admin } = await shell();
    const second = await app.admin();
    await app.quiet();
    const frames = second.take();
    expect(frames.map(({ type }) => type)).toEqual(["hello", "hijack_state", "snapshot"]);
    expect(frames[2]?.screen).toBe(BANNER + PROMPT);
    admin.take();
    expect(await app.run(second, "help kv")).toContain("kv list");
    expect(said(admin)).toContain("kv list");
  });

  it("records what it shows, and sends it to whoever asked", async () => {
    const { app, admin } = await shell({ WEBHOOK_SECRET_KEY: Buffer.alloc(32).toString("base64") });
    const posted: unknown[] = [];
    web((_url, init) => {
      posted.push(JSON.parse(String(init?.body)).event.data.data);
      return new Response("");
    });
    const hook = { url: "https://hooks.example/x", event_types: ["term"] };
    expect(await app.told("POST", `${PATH}/webhooks`, hook)).toMatchObject({ status: 200 });
    const before = events(app).length;
    await app.run(admin, "nope");
    const written = events(app).slice(before);
    expect(written.map(({ type }) => type)).toEqual(["term", "term"]);
    expect(posted).toEqual(written.map(({ data }) => (data as { data: string }).data));
    expect(posted[0]).toBe("nope\r\n");
  });

  it("ends with the last who leaves, and is a new one for the next", async () => {
    const { app, admin } = await shell();
    const second = await app.admin();
    await app.hangUp(admin);
    expect(await app.told("GET")).toMatchObject({ connected: true });
    await app.hangUp(second, "error");
    expect(await app.told("GET")).toMatchObject({ connected: false, lifecycle_state: "stopped" });
    expect(events(app).at(-1)).toMatchObject({ type: "worker_disconnected", data: { worker_id: SHELL } });
    expect(app.kv.session(SHELL)).toBeUndefined();
    const again = await app.admin();
    await app.quiet();
    expect(said(again)).toBe(BANNER + PROMPT);
  });

  it("ends with the last who leaves, though another one has not finished leaving", async () => {
    const { app, admin } = await shell();
    const leaving = await app.admin();
    leaving.readyState = 2;
    await app.hangUp(admin);
    expect(events(app).at(-1)).toMatchObject({ type: "worker_disconnected" });
  });

  it("plays what moves until Ctrl+C, and for nobody not at all", async () => {
    const { app, admin } = await shell();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const recording = `{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n[0.1, "o", "b"]\n`;
    web(() => new Response(recording));
    const play = "cast --fps 10 --loop http://web.example/x";
    expect(await app.run(admin, play)).toBe("");
    await vi.advanceTimersByTimeAsync(500);
    await app.quiet();
    expect(said(admin)).toBe(`${CLEAR_SCREEN}ab${CLEAR_SCREEN}a`);
    await app.say(admin, CTRL_C);
    await app.quiet();
    expect(said(admin)).toBe(`^C\r\n${PROMPT}`);
    expect(vi.getTimerCount()).toBe(0);

    await app.run(admin, play);
    expect(vi.getTimerCount()).toBe(1);
    await app.hangUp(admin);
    await app.quiet();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is ended by whoever disconnects it, and comes back when it is asked to", async () => {
    const { app, admin } = await shell();
    admin.take();
    expect(await app.told("POST", `${PATH}/disconnect`)).toMatchObject({ status: 200, connected: false });
    expect(admin.takeTypes()).toEqual(["worker_disconnected"]);
    await app.say(admin, "help\r");
    await app.quiet();
    expect(admin.take()).toEqual([]);
    expect(await app.told("POST", `${PATH}/connect`)).toMatchObject({ status: 200, connected: true });
    await app.quiet();
    expect(said(admin)).toBe(BANNER + PROMPT);
    // It runs, and is left alone.
    await app.told("POST", `${PATH}/connect`);
    await app.quiet();
    expect(admin.take()).toEqual([]);
  });

  it("is another for everybody after a restart", async () => {
    const { app, admin } = await shell();
    await app.run(admin, "help clear");
    await app.told("POST", `${PATH}/restart`);
    await app.quiet();
    expect(shownTo(admin, "of the last one")).toBe(BANNER + PROMPT);
    expect(shownTo(await app.admin())).toBe(BANNER + PROMPT);
  });

  it("shows nothing of another that ended before", async () => {
    const { app, admin } = await shell();
    await app.run(admin, "help clear");
    await app.hangUp(admin);
    const next = await app.admin();
    await app.quiet();
    expect(next.take().filter(({ type }) => type === "snapshot")).toMatchObject([{ screen: BANNER + PROMPT }]);
  });

  it("is a new one after a restart, and none while nobody is there", async () => {
    const { app, admin } = await shell();
    await app.say(admin, "he");
    admin.take();
    expect(await app.told("POST", `${PATH}/restart`)).toMatchObject({ connected: true, restarted: true });
    await app.quiet();
    expect(said(admin)).toBe(BANNER + PROMPT);
    expect(await app.run(admin, "p")).toContain("unknown command: 'p'");
    await app.hangUp(admin);
    expect(await app.told("POST", `${PATH}/connect`)).toMatchObject({ status: 409, error: "no_worker" });
    expect(await app.told("POST", `${PATH}/analyze`)).toMatchObject({ status: 409 });
  });

  it("goes when the session is deleted", async () => {
    const { app, admin } = await shell();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    web(() => new Response(`{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n`));
    await app.run(admin, "cast --loop http://web.example/x");
    expect(vi.getTimerCount()).toBe(1);
    expect(await app.told("DELETE")).toMatchObject({ status: 200 });
    await app.quiet();
    expect(vi.getTimerCount()).toBe(0);
    expect(events(app)).toEqual([]);
    expect(admin.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    await app.hangUp(admin);
    expect(events(app)).toEqual([]);
  });

  it("says in the registry that it runs, as long as somebody is there", async () => {
    const { app, admin } = await shell();
    app.kv.entries.clear();
    await app.ring();
    expect(app.kv.session(SHELL)).toMatchObject({ connected: true });
    expect(app.ctx.alarmAt).toBeDefined();
    await app.hangUp(admin);
    await app.ring();
    expect(app.kv.session(SHELL)).toBeUndefined();
  });

  it("is what no other session has", async () => {
    const app = new Deployment();
    const browser = await app.browser();
    expect(browser.takeTypes()).toEqual(["hello", "hijack_state"]);
    const connect = { method: "POST", token: await tokenFor("admin-1", ["admin"]) };
    expect((await app.ask("/api/sessions/s1/connect", connect)).status).toBe(409);
    const [again] = app.evict();
    await app.say(again as FakeSocket, "x");
    expect((again as FakeSocket).take()).toMatchObject([{ type: "error", message: "not_hijacked" }]);
  });
});

describe("a shell whose object was asleep", () => {
  it("goes on at the prompt without a word", async () => {
    const { app, admin: before } = await shell();
    before.take();
    const [admin] = app.evict() as [FakeSocket];
    await app.quiet();
    expect(admin.take()).toEqual([]);
    expect(await app.told("GET")).toMatchObject({ connected: true, lifecycle_state: "running" });
    await app.say(admin, "clear\r");
    await app.quiet();
    expect(said(admin)).toBe(`clear\r\n${CLEAR_SCREEN}${PROMPT}`);
  });

  it("goes on with the line that was typed, and all see the same", async () => {
    const { app, admin: before } = await shell();
    await app.say(before, "help cle");
    const [admin] = app.evict() as [FakeSocket];
    const late = await app.admin();
    expect(late.take()).toMatchObject([{}, {}, { type: "snapshot", screen: `${BANNER}${PROMPT}help cle` }]);
    admin.take();
    await app.say(late, "ar\r");
    await app.quiet();
    expect(said(admin)).toMatch(/^ar\r\nclear .* terminal screen/);
    expect(await app.told("GET", `${PATH}/snapshot`)).not.toHaveProperty("snapshot.typed");
  });

  it.each(["a key", "a viewer", "the alarm"])(
    "shows everybody a new prompt where it was cut off: %s",
    async (wakes) => {
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      const { app, admin: before } = await shell();
      web(() => new Response(`{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n[0.1, "o", "b"]\n`));
      await app.run(before, "cast --fps 10 --loop http://web.example/x");
      await vi.advanceTimersByTimeAsync(500);
      await app.quiet();
      before.take();
      vi.clearAllTimers();
      const [admin] = app.evict() as [FakeSocket];
      if (wakes === "a key") {
        await app.say(admin, "");
      } else if (wakes === "the alarm") {
        await app.ring();
      }
      const late = await app.admin();
      await app.quiet();
      expect(shownTo(late)).toBe(shownTo(admin));
      expect(events(app).at(-1)).toMatchObject({ type: "term", data: { data: `\r\n${PROMPT}` } });
      await app.run(admin, "help clear");
      expect(said(late)).toContain("terminal screen");
    },
  );

  it("begins anew when nobody knows any more what was shown", async () => {
    const { app } = await shell();
    app.ctx.db.exec("UPDATE session_state SET last_snapshot_json = NULL");
    const [admin] = app.evict() as [FakeSocket];
    await app.quiet();
    expect(shownTo(admin, "of the last one")).toBe(`\r\n${PROMPT}`);
    expect(shownTo(await app.admin())).toBe(`\r\n${PROMPT}`);
  });

  it("does not run a line again that was run", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { app, admin: before } = await shell();
    let asked = 0;
    web(() => {
      asked += 1;
      return new Response(`{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n`);
    });
    await app.say(before, "cast --loop http://web.example/x");
    await app.say(before, "\r");
    await app.quiet();
    vi.clearAllTimers();
    const [admin] = app.evict() as [FakeSocket];
    await app.say(admin, "\r");
    await app.quiet();
    expect(asked).toBe(1);
  });

  it("puts its screen away with each output, but once a second while something moves", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    const { app, admin } = await shell();
    const saved = vi.spyOn(SqliteStateStore.prototype, "saveSnapshot");
    const typed = () => saved.mock.calls.splice(0).map(([, snapshot]) => snapshot?.typed);
    await app.say(admin, "he");
    expect(typed()).toEqual(["he"]);
    web(() => new Response(`{"version": 2, "width": 4, "height": 1}\n[0.0, "o", "a"]\n`));
    await app.say(admin, CTRL_C);
    await app.quiet();
    typed();
    await app.run(admin, "cast --fps 100 --loop http://web.example/x");
    expect(typed()).toEqual([null]);
    await vi.advanceTimersByTimeAsync(990);
    await app.quiet();
    expect(typed()).toEqual([]);
    await vi.advanceTimersByTimeAsync(2000);
    await app.quiet();
    expect(typed()).toEqual([null, null]);
    await app.say(admin, CTRL_C);
    await app.quiet();
    expect(typed()).toEqual([null, ""].slice(-1));
  });

  it("ends when the last one leaves who woke it", async () => {
    const { app } = await shell();
    const [admin] = app.evict() as [FakeSocket];
    await app.hangUp(admin);
    expect(events(app).at(-1)).toMatchObject({ type: "worker_disconnected" });
    expect(app.kv.session(SHELL)).toBeUndefined();
  });

  it("does not come back that was disconnected", async () => {
    const { app } = await shell();
    await app.told("POST", `${PATH}/disconnect`);
    const [admin] = app.evict() as [FakeSocket];
    admin.take();
    await app.say(admin, "help\r");
    await app.quiet();
    expect(admin.take()).toEqual([]);
    expect(await app.told("GET")).toMatchObject({ connected: false });
  });

  it("is a new one for whoever comes when nobody was left", async () => {
    const { app, admin: before } = await shell();
    before.readyState = 3;
    app.evict();
    expect(await app.told("GET")).toMatchObject({ connected: false });
    const admin = await app.admin();
    await app.quiet();
    expect(said(admin)).toBe(BANNER + PROMPT);
  });
});

describe("what a session asks of its shell", () => {
  it("is the screen, as it was shown or as it is", async () => {
    const { app, admin } = await shell();
    admin.take();
    await app.say(admin, { type: "snapshot_req" });
    expect(admin.take()).toMatchObject([{ type: "snapshot", screen: BANNER + PROMPT }]);
    expect(await app.told("GET", `${PATH}/snapshot`)).toMatchObject({ prompt_id: "ushell_prompt" });
  });

  it("is nothing for who joins, for the screen that is stored is the present one", async () => {
    const { app, admin } = await shell();
    admin.take();
    const late = await app.admin();
    await app.quiet();
    const screens = (socket: FakeSocket) => socket.take().filter(({ type }) => type === "snapshot");
    expect(screens(late)).toMatchObject([{ screen: BANNER + PROMPT }]);
    expect(screens(admin)).toEqual([]);
  });

  it("is to clear the screen, and the line that is typed there", async () => {
    const { app, admin } = await shell();
    await app.say(admin, "half");
    admin.take();
    expect(await app.told("POST", `${PATH}/clear`)).toMatchObject({ status: 200 });
    expect(admin.take()).toMatchObject([{ type: "term", data: CLEAR_SCREEN + PROMPT }]);
    expect(await app.run(admin, "help clear")).toContain("erase the terminal screen");
    const late = await app.admin();
    const [screen] = late.take().filter(({ type }) => type === "snapshot");
    expect(String(screen?.screen).startsWith(`${CLEAR_SCREEN}${PROMPT}help clear\r\n`)).toBe(true);
  });

  it("is a clear of a shell that was woken, too", async () => {
    const { app, admin: before } = await shell();
    await app.say(before, "half");
    const [admin] = app.evict() as [FakeSocket];
    await app.quiet();
    admin.take();
    await app.told("POST", `${PATH}/clear`);
    await app.say(admin, "x");
    expect(said(admin)).toBe(`${CLEAR_SCREEN}${PROMPT}x`);
  });

  it("is a screen for whoever comes after it was woken, too", async () => {
    const { app } = await shell();
    app.evict();
    await app.quiet();
    const late = await app.admin();
    expect(late.take()).toMatchObject([{}, {}, { type: "snapshot", screen: BANNER + PROMPT }]);
  });

  it("is what it makes of itself", async () => {
    const { app, admin } = await shell();
    await app.say(admin, "he");
    admin.take();
    const { analysis } = await app.told("POST", `${PATH}/analyze`);
    expect(analysis).toBe(`[ushell analysis — session: ${SHELL}]\nconnected: True\ncurrent_line: 'he'`);
    expect(admin.take()).toEqual([{ type: "analysis", formatted: analysis, ts: expect.any(Number) }]);
  });

  it("is to wait for whoever cannot follow", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { app, admin } = await shell({
      BACKPRESSURE_HIGH_WATER_BYTES: "4096",
      BACKPRESSURE_LOW_WATER_BYTES: "2048",
    });
    await app.say(admin, { type: "ack", bytes: 1 });
    for (const line of ["help", "clear", "help", "clear", "help", "clear", "help"]) {
      await app.run(admin, line);
    }
    // It holds back what it has to say, and takes what is typed.
    await app.say(admin, "clear\r");
    await app.quiet();
    expect(admin.take()).toEqual([]);
    await app.say(admin, { type: "ack", bytes: 1_000_000 });
    await app.quiet();
    expect(admin.take()).toMatchObject([{ type: "snapshot" }, { type: "term", data: CLEAR_SCREEN + PROMPT }]);
  });

  it("is a screen that begins with the last that covered all of it, and has an end", async () => {
    const { app, admin } = await shell();
    const screen = async () => (await app.told("GET", `${PATH}/snapshot`)).snapshot as { screen: string };
    await app.run(admin, "clear");
    expect((await screen()).screen).toBe(CLEAR_SCREEN + PROMPT);
    const long = "é😀".repeat(SHELL_FRAME_CHARS * 4);
    const output = [1, 2, 3].map((at) => JSON.stringify([at / 1000, "o", long])).join("\n");
    web(() => new Response(`{"version": 2, "width": 4, "height": 1}\n${output}\n`));
    await app.say(admin, "cast --fps 1000 http://web.example/x\r");
    await vi.waitFor(async () => expect((await screen()).screen.endsWith(PROMPT)).toBe(true), 10_000);
    expect([...(await screen()).screen]).toHaveLength(KEPT_CHARS);
    const pieces = events(app)
      .map(({ data }) => String((data as { data?: string }).data ?? ""))
      .filter((data) => data.includes("é"));
    expect(Math.max(...pieces.map((piece) => [...piece].length))).toBeLessThanOrEqual(SHELL_FRAME_CHARS);
    expect(pieces.join("")).toContain(long);
  });
});

describe("pictures and recordings", () => {
  it("are as large as a Worker has room for", async () => {
    const { app, admin } = await shell();
    const [row] = loadGolden<{ rows: { data: string }[] }>("photos_golden.json").rows as [{ data: string }];
    const photo = Uint8Array.from(Buffer.from(row.data, "base64"));
    web((url) => new Response(url.endsWith("jpeg") ? photo : claiming(photo, 1921, 1093)));
    admin.take();
    await app.say(admin, "render --cols 2 --rows 1 http://web.example/jpeg\r");
    let shown = "";
    await vi.waitFor(() => {
      shown += said(admin);
      expect(shown.endsWith(PROMPT)).toBe(true);
    });
    expect(shown).toContain("\x1b[38;2;");
    expect(await app.run(admin, "render http://web.example/large")).toContain(
      "cannot decode image: image is too large for a Worker, which reads 2097152 pixels a frame",
    );
    web(() => new Response(new Uint8Array(SHELL_DOWNLOAD_BYTES + 1)));
    for (const command of ["render", "cast"]) {
      expect(await app.run(admin, `${command} http://web.example/long`)).toContain(
        "cannot fetch: longer than 8 MiB, which is what a Worker reads",
      );
    }
  });
});

describe("the commands about the deployment", () => {
  const entry = { session_id: "s1", lifecycle_state: "running", connector_type: "ssh", connected: true };

  it("list what is bound, and no value", async () => {
    const { app, admin } = await shell();
    app.kv.entries.set("session:s1", JSON.stringify(entry));
    const shown = await app.run(admin, "env");
    expect(shown).toMatch(/SESSION_REGISTRY.*binding/);
    expect(shown).toMatch(/WORKER_BEARER_TOKEN.*set/);
    expect(shown).not.toContain(String(app.env.WORKER_BEARER_TOKEN));
    expect(shown).not.toContain(ORIGIN);
  });

  it("read and write the registry, and leave out what a tunnel is opened with", async () => {
    const { app, admin } = await shell();
    app.kv.entries.clear();
    expect(await app.run(admin, "kv list")).toContain("no keys found");
    app.kv.entries.set("session:s1", JSON.stringify({ ...entry, share_token: "secret", worker_token_hash: "digest" }));
    app.kv.entries.set("profile:p1", "{}");
    expect(await app.run(admin, "KV LIST")).toBe(CYAN_NAME("session:s1") + PROMPT);
    const shown = `\x1b[2msession:s1\x1b[0m\r\n${JSON.stringify(entry)}\r\n${PROMPT}`;
    expect(await app.run(admin, "kv get s1")).toBe(shown);
    expect(await app.run(admin, "kv get session:s1")).toBe(shown);
    expect(await app.run(admin, "kv get s2")).toContain("key not found: session:s2");
    expect(await app.run(admin, "kv set s2 two  words")).toBe(`\x1b[32mset session:s2\x1b[0m\r\n${PROMPT}`);
    expect(app.kv.entries.get("session:s2")).toBe("two  words");
    expect(await app.run(admin, "kv get s2")).toBe(`\x1b[2msession:s2\x1b[0m\r\ntwo  words\r\n${PROMPT}`);
    expect(await app.run(admin, "kv delete session:s2")).toBe(`\x1b[32mdeleted session:s2\x1b[0m\r\n${PROMPT}`);
    expect(app.kv.entries.has("session:s2")).toBe(false);
    app.kv.broken = true;
    expect(await app.run(admin, "kv list")).toContain("kv failed: registry down");
  });

  it.each([
    ["kv", "usage: kv list | kv get <key> | kv set <key> <value> | kv delete <key>"],
    ["kv drop s1", "usage: kv list | kv get <key> | kv set <key> <value> | kv delete <key>"],
    ["kv get", "usage: kv get <key>"],
    ["kv set s1", "usage: kv set <key> <value>"],
    ["kv delete", "usage: kv delete <key>"],
    ["storage", "usage: storage list | storage get <key>"],
    ["storage get", "usage: storage get <key>"],
    ["sessions kill", "usage: sessions kill <session_id>"],
    ["sessions kill a/b", "usage: sessions kill <session_id>"],
  ])("say how %s is meant", async (line, usage) => {
    const { app, admin } = await shell();
    expect(await app.run(admin, line)).toBe(`\x1b[31merror:\x1b[0m ${usage}\r\n${PROMPT}`);
  });

  it("read what the object holds under names, and none of its tables", async () => {
    const { app, admin } = await shell();
    expect(await app.run(admin, "storage list")).toContain("no storage keys found");
    app.ctx.named.set("text", "as it is").set("more", { n: 1 });
    expect(await app.run(admin, "storage list")).toBe(CYAN_NAME("text") + CYAN_NAME("more") + PROMPT);
    expect(await app.run(admin, "storage get text")).toBe(`\x1b[2mtext\x1b[0m\r\nas it is\r\n${PROMPT}`);
    expect(await app.run(admin, "storage get more")).toContain('{"n":1}');
    expect(await app.run(admin, "storage get none")).toContain("key not found: none");
  });

  it("list the sessions, and nothing that a terminal would obey", async () => {
    const { app, admin } = await shell();
    app.kv.entries.clear();
    expect(await app.run(admin, "sessions")).toContain("no sessions found");
    app.kv.entries.set("session:s1", JSON.stringify(entry));
    app.kv.entries.set("session:s2", JSON.stringify({ connector_type: "\x1b]0;x\x07", connected: false }));
    const lines = (await app.run(admin, "sessions all")).split("\r\n");
    expect(lines[0]).toMatch(/session_id.*state.*type.*status/);
    expect(lines[2]).toMatch(/^ {2}s1 +running +ssh +live *$/);
    expect(lines[3]).toMatch(/^ {2}\? +\? +\uFFFD\]0;x\uFFFD +idle *$/);
    app.kv.entries.set("session:\x1bc", "").set("session:s3", "\x1b[2J");
    expect(await app.run(admin, "kv list")).toContain("session:\uFFFDc");
    expect(await app.run(admin, "kv get s3")).toContain("\uFFFD[2J");
  });

  it("have a deployment without a registry", async () => {
    const { app, admin } = await shell({ SESSION_REGISTRY: undefined });
    expect(await app.run(admin, "kv list")).toContain("SESSION_REGISTRY KV binding not available");
    expect(await app.run(admin, "sessions")).toContain("no sessions found");
  });
});

describe("sessions kill", () => {
  it("ends a session, and says so", async () => {
    const { app, admin } = await shell();
    const other = new Deployment("s2");
    app.others.set("s2", other);
    const browser = await other.connect("/ws/worker/s2/term", { token: String(app.env.WORKER_BEARER_TOKEN) });
    app.kv.entries.set("session:s2", JSON.stringify({ session_id: "s2" }));
    expect(await app.run(admin, "sessions kill s2")).toBe(`\x1b[32mended s2\x1b[0m\r\n${PROMPT}`);
    expect(browser.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    expect(app.kv.entries.has("session:s2")).toBe(false);
    expect(await app.run(admin, "sessions kill s2")).toBe(`\x1b[31merror:\x1b[0m session not found: s2\r\n${PROMPT}`);
  });

  it("ends one that only the registry or only its object knows", async () => {
    const { app, admin } = await shell();
    app.kv.entries.set("session:listed", JSON.stringify({ session_id: "listed" }));
    expect(await app.run(admin, "sessions kill listed")).toContain("ended listed");
    expect(app.kv.entries.has("session:listed")).toBe(false);
    const kept = new Deployment("kept");
    app.others.set("kept", kept);
    await kept.connect("/ws/worker/kept/term", { token: String(app.env.WORKER_BEARER_TOKEN) });
    expect(await app.run(admin, "sessions kill kept")).toContain("ended kept");
    expect(await app.run(admin, "sessions kill none")).toContain("session not found: none");
  });

  it("says what went wrong", async () => {
    const { app, admin } = await shell();
    app.env.SESSION_RUNTIME = {
      idFromName: (name) => name,
      get: () => ({ fetch: async () => new Response("", { status: 503 }) }),
    };
    app.kv.entries.set("session:s2", JSON.stringify({ session_id: "s2" }));
    expect(await app.run(admin, "sessions kill s2")).toBe(`\x1b[31merror:\x1b[0m s2 answered 503\r\n${PROMPT}`);
    expect(app.kv.entries.has("session:s2")).toBe(true);
    delete app.env.SESSION_RUNTIME;
    expect(await app.run(admin, "sessions kill s2")).toBe(
      `\x1b[31merror:\x1b[0m SESSION_RUNTIME DO binding not available\r\n${PROMPT}`,
    );
  });

  it("may be its own end", async () => {
    const { app, admin } = await shell();
    await app.say(admin, `sessions kill ${SHELL}\r`);
    await app.quiet();
    expect(admin.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    expect(events(app)).toEqual([]);
  });
});

interface EgressRow {
  name: string;
  block: boolean | null;
  proxy: string | null;
  line: string;
  output: string;
}
const EGRESS = loadGolden<{
  hosts: Record<string, string[]>;
  pages: Record<string, { status: number; body: string; location: string | null }>;
  rows: EgressRow[];
}>("ushellegress_golden.json");

/** A Worker cannot look up a name, has no proxy, and is connected to nothing private. */
const looksUp = ({ line }: EgressRow) =>
  Object.keys(EGRESS.hosts)
    .filter((host) => !["web.example", "six.example", "proxy.example"].includes(host))
    .concat("nowhere.example")
    .some((host) => line.includes(host) || line.endsWith("web.example/in"));
const APPLIES = EGRESS.rows.filter((row) => row.proxy === null && !(row.block && looksUp(row)));

describe("where the commands may go", () => {
  it.each(APPLIES)("$name (blocked: $block)", async ({ block, line, output }) => {
    web((url) => {
      const page = EGRESS.pages[url] ?? { status: 404, body: "nothing here", location: null };
      return new Response(page.body, {
        status: page.status,
        headers: page.location === null ? {} : { Location: page.location },
      });
    });
    const { app, admin } = await shell(
      block === null ? {} : { SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES: String(block) },
    );
    let shown = await app.run(admin, line);
    if (output.includes("hi")) {
      await vi.waitFor(() => {
        shown += said(admin);
        expect(shown.endsWith(PROMPT)).toBe(true);
      });
    }
    expect(shown).toBe(output);
  });

  it("is most of what the corpus has", () => {
    expect(APPLIES.length).toBeGreaterThanOrEqual(25);
  });
});
