//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { once } from "node:events";
import { existsSync, statSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import { expect, it, onTestFinished, vi } from "vitest";
import { MAX_PAM_LINE, type PamEvent } from "../../pty/index.ts";
import { socketFolder, listener as somebody } from "../../testing/capture-peer.ts";
import { notify } from "../../testing/pam-login.ts";
import { recording } from "../../testing/recording-logger.ts";
import { ByteReader } from "../connect/byte-reader.ts";
import { LINE_TIMEOUT_MS, listenForLogins, MAX_UNENDED_BYTES } from "./listener.ts";

const OPEN = { event: "open", username: "ada", tty: "pts/3", pid: 7 };

/** A listener, and whom it heard of. */
async function listening(handle?: (event: PamEvent) => Promise<void>) {
  const path = join(socketFolder(), "n.sock");
  const log = recording();
  const heard: string[] = [];
  const stop = await listenForLogins(
    path,
    async (event) => {
      heard.push(`${event.event} ${event.username}`);
      await handle?.(event);
    },
    log.logger,
  );
  let isOver = false;
  const over = async () => {
    if (!isOver) {
      isOver = true;
      await stop();
    }
  };
  onTestFinished(over);
  return { path, log, heard, stop: over };
}

it("hears what is told, and only whoever may connect tells it", async () => {
  const { path, heard, stop } = await listening();
  expect(statSync(path).mode & 0o777).toBe(0o600);
  await notify(path, OPEN, { ...OPEN, event: "close" });
  await notify(path, { ...OPEN, username: "bob" });
  await vi.waitFor(() => expect(heard).toEqual(["open ada", "close ada", "open bob"]));
  await stop();
  expect(existsSync(path)).toBe(false);
});

it("takes a line in pieces, and the last one without its end", async () => {
  const { path, heard } = await listening();
  const socket = connect({ path });
  await once(socket, "connect");
  const line = JSON.stringify(OPEN);
  socket.write(line.slice(0, 9));
  await new Promise((resolve) => setTimeout(resolve, 20));
  socket.write(`${line.slice(9)}\n${JSON.stringify({ ...OPEN, username: "bob" })}`);
  socket.end();
  await vi.waitFor(() => expect(heard).toEqual(["open ada", "open bob"]));
});

it("goes on after a line that is none, one that is too long, and one that could not be dealt with", async () => {
  const { path, heard, log } = await listening(async ({ username }) => {
    if (username === "eve") {
      throw new Error("no");
    }
  });
  const long = { ...OPEN, username: "x".repeat(MAX_PAM_LINE) };
  await notify(path, "secret nonsense", long, { ...OPEN, username: "eve" }, OPEN);
  await vi.waitFor(() => expect(heard).toEqual(["open eve", "open ada"]));
  expect(log.lines.map(({ level, event }) => [level, event])).toEqual([
    ["warn", "pam_notify_bad_line"],
    ["warn", "pam_notify_oversized_line"],
    ["error", "pam_notify_handler_failed"],
  ]);
  expect(log.events("pam_notify_handler_failed")).toEqual([
    expect.objectContaining({ event: "open", username: "eve" }),
  ]);
  expect(JSON.stringify(log.lines)).not.toContain("nonsense");
});

it("takes as much as a line may have", async () => {
  const { path, heard } = await listening();
  const empty = JSON.stringify({ ...OPEN, more: "" }).length;
  await notify(path, { ...OPEN, more: "x".repeat(MAX_PAM_LINE - empty) });
  await vi.waitFor(() => expect(heard).toEqual(["open ada"]));
});

it("lets go of whoever never ends a line", async () => {
  const { path, heard, log } = await listening();
  const socket = connect({ path });
  socket.on("error", () => undefined);
  const closed = new Promise((resolve) => socket.once("close", resolve));
  socket.write("x".repeat(MAX_UNENDED_BYTES + 1));
  await closed;
  expect(log.events("pam_notify_endless_line")).toHaveLength(1);
  await notify(path, OPEN);
  await vi.waitFor(() => expect(heard).toEqual(["open ada"]));
});

it("goes on after a sender that breaks off", async () => {
  const { path, heard } = await listening();
  vi.spyOn(ByteReader.prototype, "take").mockRejectedValueOnce(new Error("reset"));
  await notify(path, { ...OPEN, username: "bob" }).catch(() => undefined);
  await notify(path, OPEN);
  await vi.waitFor(() => expect(heard).toEqual(["open ada"]));
});

it("lets go of whoever takes too long over a line", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  onTestFinished(() => void vi.useRealTimers());
  const { path, log } = await listening();
  const socket = connect({ path });
  const closed = once(socket, "close");
  socket.resume();
  await once(socket, "connect");
  await vi.waitFor(() => expect(vi.getTimerCount()).toBe(1));
  vi.advanceTimersByTime(LINE_TIMEOUT_MS - 100);
  await new Promise((resolve) => setImmediate(resolve));
  expect(log.lines).toEqual([]);
  vi.advanceTimersByTime(100);
  await closed;
  expect(log.events("pam_notify_line_timeout")).toHaveLength(1);
});

it("ends once what it has heard is dealt with", async () => {
  let finish: () => void = () => undefined;
  const { path, heard, stop } = await listening(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  const socket = connect({ path });
  socket.on("error", () => undefined);
  socket.write(`${JSON.stringify(OPEN)}\n`);
  await vi.waitFor(() => expect(heard).toHaveLength(1));
  let isOver = false;
  const over = stop().then(() => {
    isOver = true;
  });
  await new Promise((resolve) => setTimeout(resolve, 30));
  expect(isOver).toBe(false);
  finish();
  await over;
});

it("takes the place of a socket that nobody listens on, and of nothing else", async () => {
  const folder = socketFolder();
  const listen = (path: string) => listenForLogins(path, async () => undefined, recording().logger);
  writeFileSync(join(folder, "file"), "");
  await expect(listen(join(folder, "file"))).rejects.toThrow("EADDRINUSE");
  await somebody(join(folder, "live"));
  await expect(listen(join(folder, "live"))).rejects.toThrow("EADDRINUSE");
  await expect(listen("relative")).rejects.toThrow("absolute");
});
