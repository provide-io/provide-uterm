//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Captured sessions over a restart of the server, from the socket to the browser. */

import {
  chmodSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { CHANNEL_STDOUT } from "../pty/capture.ts";
import { captureFrame, produce, socketFolder } from "../testing/capture-peer.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, serve } from "../testing/served.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import {
  captureStateStore,
  isCaptureSocketAllowed,
  PRUNE_INTERVAL_S,
  restoreCaptureSessions,
} from "./capture-state.ts";
import type { AppServices } from "./feature.ts";

const alive = vi.hoisted(() => new Set<string>());
vi.mock("../capturestate/login-process.ts", () => ({ isLoginAlive: (id: string) => alive.has(id) }));

const ID = "pam-ann-capture-7-12";
let home: string;
beforeEach(() => {
  home = socketFolder();
  alive.clear();
});

const log = recording();
let now = 1_700_000_000;

/** A server that keeps captured sessions in `home`, up and with its sessions started. */
async function up(more: Record<string, unknown> = {}, kept: Record<string, unknown> = {}): Promise<BootstrappedServer> {
  const server = serve(
    [],
    {
      session_persistence: {
        persist_capture: true,
        previous_keep_days: 2,
        previous_scrollback_lines: 3,
        state_dir: join(home, "state"),
        ...kept,
      },
      pam: { capture_socket_dir: home },
      recording: { enabled_by_default: true, directory: join(home, "recordings") },
      ...more,
    },
    { logger: log.logger, now: () => now },
  );
  const stop = await server.app.start();
  await server.runtimes.startAutoStart();
  downs.set(server, async () => {
    downs.delete(server);
    await server.runtimes.stopAll();
    await stop();
  });
  onTestFinished(async () => downs.get(server)?.());
  return server;
}
const downs = new Map<BootstrappedServer, () => Promise<void>>();
const down = async (server: BootstrappedServer) => downs.get(server)?.();

const SESSION = { session_id: ID, connector_type: "pty_capture", visibility: "private", auto_start: true };
const socketPath = () => join(home, "one.sock");
const make = (server: BootstrappedServer, more = {}) =>
  ask(server, "POST", "/api/sessions", { ...SESSION, connector_config: { socket_path: socketPath() }, ...more });
const file = (kind: string) => JSON.parse(readFileSync(join(home, "state", kind, `${ID}.json`), "utf-8"));

/** Print `text` in the captured terminal, and wait until `server` shows it. */
async function print(server: BootstrappedServer, text: string): Promise<void> {
  await vi.waitFor(() => expect(existsSync(socketPath())).toBe(true));
  await produce(socketPath(), captureFrame(CHANNEL_STDOUT, text));
  await vi.waitFor(async () => {
    const { body } = await ask(server, "GET", `/api/sessions/${ID}/snapshot?wait_ms=50`);
    expect(body.screen).toContain(text.trim().split("\n").at(-1));
  }, 5000);
}

describe("a login that outlives the server", () => {
  it("is there again with its screen, its scrollback and its recording", async () => {
    alive.add(ID);
    const first = await up();
    expect((await make(first)).status).toBe(200);
    await ask(first, "PATCH", `/api/sessions/${ID}`, { owner: "ann:1", input_mode: "hijack" });
    await print(first, Array.from({ length: 30 }, (_, i) => `row ${i}`).join("\n"));
    await down(first);
    expect(file("live")).toMatchObject({
      session: { owner: "ann:1", input_mode: "hijack" },
      scrollback: ["row 3", "row 4", "row 5"],
    });

    const second = await up();
    const { body } = await ask(second, "GET", `/api/sessions/${ID}`);
    expect(body).toMatchObject({ owner: "ann:1", input_mode: "hijack", lifecycle_state: "running" });
    expect(log.events("capture_state_restored")).toEqual([{ session_id: ID }]);
    const drawn = await ask(second, "GET", `/api/sessions/${ID}/snapshot`);
    expect(drawn.body.screen).toContain("row 29");
    // The program goes on where it was.
    await print(second, "\nrow 30");
    expect((await ask(second, "GET", `/api/sessions/${ID}/snapshot`)).body.screen).toContain("row 29");

    await ask(second, "DELETE", `/api/sessions/${ID}`);
    const left = await ask(second, "GET", `/api/previous-sessions/${ID}`);
    expect(left.body).toMatchObject({ owner: "ann:1", scrollback: ["row 4", "row 5", "row 6"] });
    expect(existsSync(join(home, "state", "live", `${ID}.json`))).toBe(false);
    const recorded = readdirSync(join(home, "recordings")).filter((name) => name.includes(ID));
    expect(recorded).toHaveLength(1);
  });

  it("is written down while it runs, once its output rests", async () => {
    const server = await up();
    await make(server);
    expect(file("live")).toMatchObject({ kind: "live", session: { session_id: ID } });
    await print(server, "deck");
    await vi.waitFor(() => expect(file("live").screen?.ansi).toContain("deck"), { timeout: 5000 });
  });

  it("draws its last screen after a stop and a start as well", async () => {
    const server = await up();
    await make(server);
    await print(server, `${"\n".repeat(30)}deck`);
    await ask(server, "POST", `/api/sessions/${ID}/disconnect`);
    expect(file("live").scrollback).toHaveLength(3);
    await ask(server, "POST", `/api/sessions/${ID}/connect`);
    await print(server, "two");
    await ask(server, "DELETE", `/api/sessions/${ID}`);
    const { body } = await ask(server, "GET", `/api/previous-sessions/${ID}`);
    expect(body.scrollback).toHaveLength(3);
  });
});

describe("a login that is gone at the start", () => {
  it("leaves what it showed last", async () => {
    const first = await up();
    await make(first);
    await print(first, "bye");
    const savedAt = now;
    await down(first);
    now += 60;
    const second = await up();
    expect((await ask(second, "GET", `/api/sessions/${ID}`)).status).toBe(404);
    const { body } = await ask(second, "GET", "/api/previous-sessions");
    expect(body.sessions).toEqual([expect.objectContaining({ id: ID, ended_at: savedAt })]);
    expect(log.events("capture_state_login_gone")).toEqual([{ session_id: ID }]);
  });

  it("is taken for gone when its socket is not where they are confined to", async () => {
    alive.add(ID);
    const first = await up();
    await make(first);
    await down(first);
    mkdirSync(join(home, "other"));
    const kept = file("live");
    const second = await up({ pam: { capture_socket_dir: join(home, "other") } });
    expect((await ask(second, "GET", `/api/sessions/${ID}`)).status).toBe(404);
    expect(log.events("capture_state_restore_refused").at(-1)).toEqual({
      session_id: ID,
      reason: "socket_not_confined",
    });
    await down(second);
    // One that says none is nowhere.
    const path = join(home, "state", "live", `${ID}.json`);
    writeFileSync(path, JSON.stringify({ ...kept, session: { ...kept.session, connector_config: {} } }));
    await up();
    expect(existsSync(path)).toBe(false);
  });
});

describe("a restart", () => {
  it("leaves the file of a session there is no room for", async () => {
    alive.add(ID);
    const first = await up();
    await make(first);
    await down(first);
    const full = await up({ server: { max_sessions: 1 }, sessions: [{ session_id: "one", auto_start: false }] });
    expect((await ask(full, "GET", `/api/sessions/${ID}`)).status).toBe(404);
    expect(log.events("capture_state_restore_skipped")).toEqual([{ session_id: ID, reason: "session_limit" }]);
    await down(full);
    const named = await up({ sessions: [{ session_id: ID, auto_start: false, display_name: "another" }] });
    expect((await ask(named, "GET", `/api/sessions/${ID}`)).body.display_name).toBe("another");
    await down(named);
    const room = await up({ server: { max_sessions: 1 } });
    expect((await ask(room, "GET", `/api/sessions/${ID}`)).status).toBe(200);
  });

  it("takes nothing up when only what ends is kept", async () => {
    alive.add(ID);
    const first = await up();
    await make(first);
    await print(first, "bye");
    await down(first);
    const second = await up({}, { persist_capture: false });
    expect((await ask(second, "GET", `/api/sessions/${ID}`)).status).toBe(404);
    expect(file("live").kind).toBe("live");
  });

  it("does nothing on a server that keeps none", async () => {
    const server = await up({}, { persist_capture: false, previous_keep_days: 0, state_dir: null });
    expect((await make(server)).status).toBe(200);
    expect((await ask(server, "GET", "/api/previous-sessions")).body).toEqual({ sessions: [] });
    expect((await ask(server, "GET", `/api/previous-sessions/${ID}`)).status).toBe(404);
    await restoreCaptureSessions({ captureState: undefined, hub: server.hub } as unknown as AppServices);
  });
});

it("is asked for once an hour which have been kept long enough", async () => {
  const server = await up();
  await make(server);
  await print(server, "bye");
  await ask(server, "DELETE", `/api/sessions/${ID}`);
  await down(server);
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  onTestFinished(() => {
    vi.useRealTimers();
  });
  await up();
  const kept = () => readdirSync(join(home, "state", "previous")).length;
  now += 2 * 86_400 + 1;
  await vi.advanceTimersByTimeAsync(PRUNE_INTERVAL_S * 1000 - 1);
  expect(kept()).toBe(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(kept()).toBe(0);
});

describe("the directory", () => {
  const settings = (state_dir: string) => ({
    persist_capture: true,
    previous_keep_days: 0,
    previous_scrollback_lines: 0,
    state_dir,
  });

  it("is made for this user alone", () => {
    expect(captureStateStore(settings(join(home, "state")), () => now)?.persists).toBe(true);
    expect(statSync(join(home, "state")).mode & 0o777).toBe(0o700);
  });

  it("stops the server when others may use it, or there can be none", () => {
    chmodSync(home, 0o755);
    const start = (state_dir: string) => () => serve([], { session_persistence: { persist_capture: true, state_dir } });
    expect(start(home)).toThrow(`session_persistence.state_dir ${home}: mode 0755, not 0700`);
    const nowhere = join(home, "a", "b");
    expect(start(nowhere)).toThrow(`session_persistence.state_dir ${nowhere}: cannot create: ENOENT`);
  });
});

describe("where a capture socket may be", () => {
  const allowed = (path: string, own: string | null, notify: string | null = null) =>
    isCaptureSocketAllowed(path, { capture_socket_dir: own, notify_socket: notify }, log.logger);

  it("is below the directory for them, or beside the notify socket", () => {
    const [inside, outside] = [join(home, "in"), join(home, "out")];
    mkdirSync(inside);
    mkdirSync(outside);
    symlinkSync(outside, join(inside, "link"));
    expect(allowed(join(inside, "a.sock"), inside)).toBe(true);
    expect(allowed(join(inside, "x", "..", "a.sock"), inside, join(outside, "n.sock"))).toBe(true);
    expect(allowed(join(inside, "a.sock"), null, join(inside, "n.sock"))).toBe(true);
    expect(allowed(join(inside, "a.sock"), "", join(inside, "n.sock"))).toBe(true);
    for (const path of [join(outside, "a"), join(inside, "..", "a"), join(inside, "link", "a"), `${inside}x/a`, ""]) {
      expect(allowed(path, inside), path).toBe(false);
    }
    expect(allowed(join(outside, "a.sock"), null, join(inside, "n.sock"))).toBe(false);
    expect(log.events("pam_capture_socket_confined").at(-1)).toEqual({
      socket: join(outside, "a.sock"),
      directory: inside,
    });
  });

  it("is anywhere when nothing confines them, and nowhere when that cannot be told", () => {
    expect(allowed("/anywhere", null)).toBe(true);
    symlinkSync(join(home, "none"), join(home, "link"));
    expect(allowed(join(home, "link", "a"), join(home, "link"))).toBe(false);
    expect(allowed(join(home, "link", "a"), home)).toBe(false);
  });
});
