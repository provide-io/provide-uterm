//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { execFileSync } from "node:child_process";
import { chmodSync, mkdirSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, onTestFinished } from "vitest";
import { socketFolder } from "../../testing/capture-peer.ts";
import { loadGolden } from "../../testing/golden.ts";
import { recording } from "../../testing/recording-logger.ts";
import { MAX_LOGIN_RECORD_BYTES, type Owners, recordedLogins, trustedOwners } from "./adopt.ts";

interface Row {
  name: string;
  directory: { mode: string; uid: number };
  record: { kind: "file" | "symlink" | "directory" | "fifo"; mode: string; pid: number; size: number; uid: number };
  adopted: boolean;
}
const { login_records: rows } = loadGolden<{ login_records: Row[] }>("security_platform_golden.json");

/** The user the server of the corpus runs as. */
const SERVER = 1000;
const own = process.getuid?.() as number;
const MINE: Owners = { directory: [own], record: own };

/** What `pam_uterm` writes of the login of `pid`. */
const record = (directory: string, pid: number, changes: object = {}) => ({
  event: "open",
  mode: "capture",
  username: "ada",
  tty: "pts/1",
  pid,
  start_ticks: pid * 10,
  capture_socket: join(directory, `uterm-cap-${pid}.sock`),
  ...changes,
});
const pathOf = (directory: string, pid: number | string) => join(directory, `uterm-cap-${pid}.login`);
const write = (directory: string, pid: number, changes?: object) =>
  writeFileSync(pathOf(directory, pid), JSON.stringify(record(directory, pid, changes)));
const running = (pid: number) => (pid < 100 ? pid * 10 : undefined);

describe("who can have written a record", () => {
  it("is told by all rows of the corpus", () => expect(rows).toHaveLength(17));

  it.each(rows)("$name", async ({ directory: folder, record: of, adopted }) => {
    const directory = join(socketFolder(), "capture");
    mkdirSync(directory);
    const text = JSON.stringify(record(directory, 4242, { pid: of.pid })).padEnd(of.size);
    const path = pathOf(directory, 4242);
    if (of.kind === "file") {
      writeFileSync(path, text);
    } else if (of.kind === "symlink") {
      writeFileSync(join(directory, "elsewhere"), text);
      symlinkSync(join(directory, "elsewhere"), path);
    } else if (of.kind === "directory") {
      mkdirSync(path);
    } else {
      execFileSync("mkfifo", [path]);
    }
    chmodSync(path, Number.parseInt(of.mode, 8));
    // Not every bit is this user's to set, and none of those is looked at.
    chmodSync(directory, Number.parseInt(folder.mode, 8) & 0o1777);
    // Every file here is this user's, so whom to trust is what changes.
    const trusted = trustedOwners(SERVER);
    const mine = (uid: number, owners: readonly number[]) => (owners.includes(uid) ? own : own + 1);
    const owners = {
      directory: [mine(folder.uid, trusted.directory)],
      record: mine(of.uid, [trusted.record]),
    };
    const logins = await recordedLogins(directory, owners, () => 42420, recording().logger);
    expect(logins.length === 1).toBe(adopted);
  });

  it("is root, and in a directory of the server's own too", () => {
    expect(trustedOwners(7)).toEqual({ directory: [0, 7], record: 0 });
    expect(trustedOwners(undefined)).toEqual({ directory: [0], record: 0 });
  });
});

describe("which records are of a login that is open", () => {
  it("is told by what they say, and by the process", async () => {
    const directory = socketFolder();
    write(directory, 2);
    write(directory, 1);
    write(directory, 3, { event: "close" });
    write(directory, 4, { mode: "notify" });
    write(directory, 5, { capture_socket: "/tmp/uterm-cap-5.sock" });
    write(directory, 6, { pid: 1 });
    write(directory, 7, { start_ticks: 1 });
    write(directory, 8, { start_ticks: 0 });
    write(directory, 9, { more: "x".repeat(MAX_LOGIN_RECORD_BYTES) });
    // Ended, and one of which nobody can tell.
    write(directory, 100);
    write(directory, 101, { start_ticks: 0 });
    writeFileSync(pathOf(directory, 10), "{");
    for (const name of [pathOf(directory, "x"), pathOf(directory, "+1"), `${pathOf(directory, 1)}~`]) {
      writeFileSync(name, "");
    }
    const { logger, lines } = recording();
    const logins = await recordedLogins(directory, MINE, running, logger);
    expect(logins.map(({ pid, username }) => [pid, username])).toEqual([
      [1, "ada"],
      [2, "ada"],
    ]);
    const said = Object.fromEntries(
      lines.map(({ level, fields: { path, reason } }) => [/\d+(?=\.login)/.exec(String(path))?.[0], [level, reason]]),
    );
    expect(said).toEqual({
      3: ["warn", "wrong_event"],
      4: ["warn", "wrong_event"],
      5: ["warn", "socket_mismatch"],
      6: ["warn", "pid_mismatch"],
      7: ["debug", "login_ended"],
      8: ["debug", "login_ended"],
      9: ["warn", "too_large"],
      10: ["warn", "bad_json"],
      100: ["debug", "login_ended"],
      101: ["debug", "login_ended"],
    });
  });

  it("takes one that is as long as it may be", async () => {
    const directory = socketFolder();
    const text = JSON.stringify(record(directory, 1));
    writeFileSync(pathOf(directory, 1), text.padEnd(MAX_LOGIN_RECORD_BYTES));
    expect(await recordedLogins(directory, MINE, running, recording().logger)).toHaveLength(1);
  });

  it("is none where nobody logged in yet, and none where it cannot be known", async () => {
    const directory = socketFolder();
    const { logger, lines } = recording();
    const found = (path: string) => recordedLogins(path, MINE, running, logger);
    expect(await found(join(directory, "missing"))).toEqual([]);
    expect(lines).toEqual([]);
    write(directory, 1);
    chmodSync(pathOf(directory, 1), 0);
    onTestFinished(() => chmodSync(pathOf(directory, 1), 0o600));
    expect(await found(directory)).toEqual([]);
    expect(await found(pathOf(directory, 1))).toEqual([]);
    expect(statSync(pathOf(directory, 1)).isFile()).toBe(true);
    expect(lines.map(({ fields }) => fields)).toEqual([
      { path: pathOf(directory, 1), reason: "read_failed EACCES" },
      { directory: pathOf(directory, 1), reason: "read_failed ENOTDIR" },
    ]);
  });
});
