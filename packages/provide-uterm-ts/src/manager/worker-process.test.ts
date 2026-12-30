//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import { existsSync, mkdirSync, readFileSync, statSync, truncateSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { isAlive, readOnce, scratch } from "../testing/manager.ts";
import {
  groupLives,
  limitedArgv,
  startWorker,
  WORKER_LOG_MAX_BYTES,
  type WorkerLimits,
  WorkerProcess,
} from "./worker-process.ts";

const NO_LIMITS: WorkerLimits = {
  worker_rlimit_nofile_soft: 0,
  worker_rlimit_nofile_hard: 0,
  worker_rlimit_as_mb: 0,
  worker_rlimit_cpu_s: 0,
};

const env = { PATH: process.env.PATH as string };

/** Start `script` as a worker, which is ended with the test. */
async function start(script: string, { limits = {}, logPath = join(scratch(), "logs", "a.log") } = {}) {
  const argv = ["/bin/sh", "-c", script];
  const worker = await startWorker({ argv, env, logPath, limits: { ...NO_LIMITS, ...limits } });
  onTestFinished(() => worker.kill());
  return { worker, logPath };
}

/** Wait until `worker` has ended, and give its exit code. */
function ended(worker: WorkerProcess): Promise<number> {
  return vi.waitFor(
    () => {
      expect(worker.exitCode).toBeDefined();
      return worker.exitCode as number;
    },
    { timeout: 10_000, interval: 5 },
  );
}

/** No live member may remain at stop. Linux can still report a group until its zombies are reaped. */
async function expectGroupGone(worker: WorkerProcess): Promise<void> {
  expect(groupLives(worker.pid)).toBe(false);
  await vi.waitFor(() => expect(isAlive(-worker.pid)).toBe(false), { timeout: 1000, interval: 10 });
}

describe("a worker process", () => {
  it("leads a group, has the environment it is given and no other, and prints to its log", async () => {
    const { worker, logPath } = await start('echo "$PATH|$HOME|$(cat)"; echo oops >&2; exec sleep 60');
    expect(await readOnce(logPath, "oops")).toBe(`${env.PATH}||\noops\n`);
    expect(isAlive(-worker.pid)).toBe(true);
    expect(worker).toMatchObject({ exitCode: undefined, isStopping: false });
    expect(await worker.stop()).toBe(true);
    expect(worker).toMatchObject({ exitCode: -15, isStopping: true });
    await expectGroupGone(worker);
  });

  it("tells what it ended with", async () => {
    const { worker } = await start("exit 3");
    expect(await ended(worker)).toBe(3);
    const kill = vi.spyOn(process, "kill");
    onTestFinished(() => kill.mockRestore());
    // Its number may be another's by now.
    expect(await worker.stop()).toBe(true);
    worker.kill();
    expect(kill).not.toHaveBeenCalled();
  });

  it("is killed when it does not end by itself", async () => {
    const { worker, logPath } = await start('trap "" TERM; echo ready; while :; do sleep 0.1; done');
    await readOnce(logPath, "ready");
    expect(await worker.stop(50)).toBe(false);
    expect(worker.exitCode).toBe(-9);
    await expectGroupGone(worker);
  });

  it("takes those it started along, also those that would stay", async () => {
    const { worker, logPath } = await start(
      '(trap "" TERM; echo ready; while :; do sleep 0.1; done) & trap "exit 0" TERM; wait',
    );
    await readOnce(logPath, "ready");
    expect(await worker.stop()).toBe(true);
    expect(worker.exitCode).toBe(0);
    await expectGroupGone(worker);
  });

  it("takes them along after it has ended itself", async () => {
    const { worker, logPath } = await start("sleep 60 & echo ready");
    await readOnce(logPath, "ready");
    expect(await ended(worker)).toBe(0);
    expect(isAlive(-worker.pid)).toBe(true);
    expect(await worker.stop()).toBe(true);
    await expectGroupGone(worker);
  });

  it("cannot be one that is no program", async () => {
    const logPath = join(scratch(), "a.log");
    const start = { env, logPath, limits: NO_LIMITS };
    await expect(startWorker({ ...start, argv: ["/no/such/program"] })).rejects.toThrow("ENOENT");
    await expect(startWorker({ ...start, argv: [] })).rejects.toThrow();
    mkdirSync(`${logPath}.d`);
    await expect(startWorker({ ...start, argv: ["true"], logPath: `${logPath}.d` })).rejects.toThrow("EISDIR");
  });

  it("begins its log anew, and puts one aside that is large", async () => {
    const logPath = join(scratch(), "a.log");
    writeFileSync(logPath, "before\n");
    await ended((await start("echo now", { logPath })).worker);
    expect(await readOnce(logPath, "now")).toBe("now\n");
    expect(existsSync(`${logPath}.prev`)).toBe(false);
    truncateSync(logPath, WORKER_LOG_MAX_BYTES + 1);
    await ended((await start("echo again", { logPath })).worker);
    expect(readFileSync(logPath, "utf8")).toBe("again\n");
    expect(statSync(`${logPath}.prev`).size).toBe(WORKER_LOG_MAX_BYTES + 1);
  });
});

describe("the limits of a worker", () => {
  it.each([
    [{ worker_rlimit_nofile_soft: 100, worker_rlimit_nofile_hard: 200 }, "100 200"],
    [{ worker_rlimit_nofile_soft: 100 }, "100 100"],
    [{ worker_rlimit_nofile_hard: 200 }, "200 200"],
  ])("hold for its open files: %j", async (limits, expected) => {
    const { logPath } = await start('echo "$(ulimit -S -n) $(ulimit -H -n)"', { limits });
    expect(await readOnce(logPath, "\n")).toBe(`${expected}\n`);
  });

  it("hold for its time on the processor", async () => {
    const { logPath } = await start("ulimit -t", { limits: { worker_rlimit_cpu_s: 7 } });
    expect(await readOnce(logPath, "\n")).toBe("7\n");
  });

  it("end it before it does anything when one cannot be set", async () => {
    const { worker, logPath } = await start("echo here", { limits: { worker_rlimit_nofile_hard: 1e30 } });
    expect(await ended(worker)).not.toBe(0);
    expect(readFileSync(logPath, "utf8")).not.toContain("here");
  });

  it("are set by a shell that reads nothing of the command", () => {
    const argv = limitedArgv(["echo", "$1; id"], {
      ...NO_LIMITS,
      worker_rlimit_nofile_hard: 9,
      worker_rlimit_as_mb: 2,
      worker_rlimit_cpu_s: 3,
    });
    expect(argv).toEqual([
      "/bin/sh",
      "-c",
      "{ ulimit -S -n 9 || :; } 2>/dev/null && ulimit -H -n 9 && ulimit -S -n 9 && ulimit -v 2048 && ulimit -t 3 " +
        '&& exec "$@"',
      "sh",
      "echo",
      "$1; id",
    ]);
  });

  it("change nothing when there are none", () => {
    const argv = ["echo"];
    expect(limitedArgv(argv, NO_LIMITS)).toBe(argv);
  });
});

/** A child with number `pid`, which is no process. */
function child(pid: number): ChildProcess & EventEmitter {
  return Object.assign(new EventEmitter(), { pid }) as ChildProcess & EventEmitter;
}

describe("a worker on Windows", () => {
  it("is ended by a program, without which it lives on", async () => {
    const started = child(4_194_305);
    const worker = new WorkerProcess(started, "win32");
    const stopping = worker.stop(1000);
    started.emit("exit", 1, null);
    expect(await stopping).toBe(true);
    expect(worker.exitCode).toBe(1);
  });

  it("is not limited", async () => {
    const logPath = join(scratch(), "a.log");
    const limits = { ...NO_LIMITS, worker_rlimit_cpu_s: 7 };
    const argv = ["/bin/sh", "-c", "ulimit -t"];
    await startWorker({ argv, env, logPath, limits }, "win32");
    expect(await readOnce(logPath, "\n")).not.toBe("7\n");
  });
});

describe("groupLives", () => {
  /** A `/proc` with processes of the group of this test's, each in the state it is said to be in. */
  function proc(...stats: string[]): string {
    const directory = scratch();
    mkdirSync(join(directory, "self"));
    stats.forEach((stat, index) => {
      mkdirSync(join(directory, String(index + 1)));
      if (stat !== "") {
        writeFileSync(join(directory, String(index + 1), "stat"), stat);
      }
    });
    return directory;
  }

  it("asks the system, and on Linux whether anybody of it is more than a dead one's entry", async () => {
    const { worker } = await start("exec sleep 60");
    const { pid } = worker;
    expect(groupLives(pid, join(scratch(), "none"))).toBe(true);
    expect(groupLives(pid, proc(`1 (sleep) S 1 ${pid} 1`))).toBe(true);
    expect(groupLives(pid, proc(`1 (a) Z 9) R 1 ${pid} 1`))).toBe(true);
    expect(groupLives(pid, proc(`1 (sleep) Z 1 ${pid} 1`, `2 (x) X 1 ${pid} 1`, "3 (y) S 1 1 1", ""))).toBe(false);
    await worker.stop();
    expect(groupLives(pid, proc(`1 (sleep) S 1 ${pid} 1`))).toBe(false);
  });
});
