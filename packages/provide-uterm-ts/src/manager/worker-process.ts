//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The process of a worker, and the processes it starts itself.
 *
 * Port of `provide.uterm.manager.process_impl_spawn`. A worker leads a process
 * group, and it is that group which is stopped. The only group ever signalled
 * is one that was started here.
 */

import { type ChildProcess, spawn } from "node:child_process";
import { once } from "node:events";
import { closeSync, mkdirSync, openSync, readdirSync, readFileSync, renameSync, statSync } from "node:fs";
import { constants } from "node:os";
import { dirname } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import type { ManagerConfig } from "./config.ts";

/** From which size on what the last worker printed is put aside when the next one starts. */
export const WORKER_LOG_MAX_BYTES = 50 * 1024 * 1024;

/** How long a worker has to end when it is asked to, in milliseconds. */
export const STOP_TIMEOUT_MS = 5000;

/** How long the others of its group have when it has ended. */
const STRAGGLER_GRACE_MS = 500;

/** How long a group that was killed is watched until nobody is left. */
const KILLED_GRACE_MS = 10_000;

const GROUP_POLL_MS = 20;

/** The limits of a worker process. */
export type WorkerLimits = Pick<
  ManagerConfig,
  "worker_rlimit_nofile_soft" | "worker_rlimit_nofile_hard" | "worker_rlimit_as_mb" | "worker_rlimit_cpu_s"
>;

/** What a worker is started with. */
export interface WorkerStart {
  argv: readonly string[];
  env: Record<string, string>;
  /** Where what it prints goes. */
  logPath: string;
  limits: WorkerLimits;
}

/** What has a shell set `limits`, and then become the worker. Empty when there are none. */
function limiting(limits: WorkerLimits): string {
  const { worker_rlimit_nofile_soft: soft, worker_rlimit_nofile_hard: hard } = limits;
  const files = { soft: soft || hard, hard: hard || soft };
  return [
    // The lower one first when the limits go down, and once more for when they go up.
    ...(files.hard > 0
      ? [`{ ulimit -S -n ${files.soft} || :; } 2>/dev/null`, `ulimit -H -n ${files.hard}`, `ulimit -S -n ${files.soft}`]
      : []),
    ...(limits.worker_rlimit_as_mb > 0 ? [`ulimit -v ${limits.worker_rlimit_as_mb * 1024}`] : []),
    ...(limits.worker_rlimit_cpu_s > 0 ? [`ulimit -t ${limits.worker_rlimit_cpu_s}`] : []),
  ].join(" && ");
}

/**
 * `argv`, run under `limits`.
 *
 * Node sets none on what it starts. A shell does, and is then replaced by the
 * worker, whose process it was all along. A limit the system refuses ends it.
 */
export function limitedArgv(argv: readonly string[], limits: WorkerLimits): readonly string[] {
  const script = limiting(limits);
  return script === "" ? argv : ["/bin/sh", "-c", `${script} && exec "$@"`, "sh", ...argv];
}

/** Put aside what the last worker of that name printed, if it is much. */
function rotate(logPath: string): void {
  const size = statSync(logPath, { throwIfNoEntry: false })?.size ?? 0;
  if (size > WORKER_LOG_MAX_BYTES) {
    renameSync(logPath, `${logPath}.prev`);
  }
}

/**
 * Whether a process group has a living member.
 *
 * Linux finds a group for as long as one of its dead is not reaped. For an
 * orphan that is up to the first process, which in a container is often no
 * `init` and never does it.
 */
export function groupLives(leader: number, proc = "/proc"): boolean {
  try {
    process.kill(-leader, 0);
  } catch {
    return false;
  }
  const stats = processesIn(proc);
  return stats === undefined || stats.some((stat) => livesIn(stat, leader));
}

/** `/proc/<pid>/stat` of each process, or nothing where there is no such thing. */
function processesIn(proc: string): string[] | undefined {
  try {
    return readdirSync(proc).flatMap((name) => (/^\d+$/.test(name) ? [`${proc}/${name}/stat`] : []));
  } catch {
    return undefined;
  }
}

/** Whether a `/proc/<pid>/stat`, `pid (name) state ppid pgrp ...`, is of a living member. */
function livesIn(stat: string, group: number): boolean {
  try {
    const text = readFileSync(stat, "latin1");
    // A process may give itself any name, ")" included.
    const [state = "", , itsGroup] = text.slice(text.lastIndexOf(")") + 2).split(" ");
    return itsGroup === String(group) && !"ZXx".includes(state);
  } catch {
    // It ended meanwhile.
    return false;
  }
}

/** One worker process that was started here. */
export class WorkerProcess {
  readonly pid: number;
  readonly #platform: NodeJS.Platform;
  readonly #ended: Promise<void>;
  #exitCode: number | undefined;
  #stopping = false;
  /** Whether nobody of its group is left. Its number may be another's from then on. */
  #gone = false;

  constructor(child: ChildProcess, platform: NodeJS.Platform) {
    this.pid = child.pid as number;
    this.#platform = platform;
    this.#ended = new Promise((resolve) => {
      child.once("exit", (code, signal) => {
        this.#exitCode = code ?? -constants.signals[signal as NodeJS.Signals];
        this.#gone = !this.#lives();
        resolve();
      });
    });
  }

  /** What it ended with, a signal as its negative number. Nothing while it runs. */
  get exitCode(): number | undefined {
    return this.#exitCode;
  }

  /** Whether somebody ends it, who then says how that went. */
  get isStopping(): boolean {
    return this.#stopping;
  }

  /**
   * End it, and all it started that is still in its group.
   *
   * @returns Whether it ended by itself when it was asked to.
   */
  async stop(timeoutMs = STOP_TIMEOUT_MS): Promise<boolean> {
    this.#stopping = true;
    this.#signal("SIGTERM");
    const ended = await this.#endsWithin(timeoutMs);
    if (ended) {
      await this.#groupEnds(STRAGGLER_GRACE_MS);
    } else {
      this.#signal("SIGKILL");
      await this.#endsWithin(KILLED_GRACE_MS);
    }
    // A signal reaches the processes a group has at one moment. The child of one
    // that is forking just then is not among them, and lives on when its parent
    // dies. While it does, the group's number is not given away.
    const until = performance.now() + KILLED_GRACE_MS;
    while (!this.#gone && performance.now() < until) {
      this.#signal("SIGKILL");
      await this.#groupEnds(GROUP_POLL_MS);
    }
    return ended;
  }

  /** End it at once, without waiting for it. For when there is no time left. */
  kill(): void {
    this.#signal("SIGKILL");
  }

  #signal(signal: NodeJS.Signals): void {
    if (this.#gone) {
      return;
    }
    if (this.#platform === "win32") {
      // There are no groups, and ending a process leaves those it started.
      spawn("taskkill", ["/PID", String(this.pid), "/T", "/F"], { stdio: "ignore" }).on("error", () => undefined);
      return;
    }
    try {
      process.kill(-this.pid, signal);
    } catch {
      // It has just ended.
    }
  }

  #lives(): boolean {
    return this.#platform !== "win32" && groupLives(this.pid);
  }

  async #endsWithin(timeoutMs: number): Promise<boolean> {
    const waiting = new AbortController();
    const late = sleep(timeoutMs, undefined, { signal: waiting.signal }).catch(() => undefined);
    await Promise.race([this.#ended, late]);
    waiting.abort();
    return this.#exitCode !== undefined;
  }

  async #groupEnds(timeoutMs: number): Promise<void> {
    const until = performance.now() + timeoutMs;
    while (!this.#gone && performance.now() < until) {
      this.#gone = !this.#lives();
      if (!this.#gone) {
        await sleep(GROUP_POLL_MS);
      }
    }
  }
}

/**
 * Start a worker.
 *
 * @throws When it cannot be.
 */
export async function startWorker(
  { argv, env, logPath, limits }: WorkerStart,
  platform: NodeJS.Platform = process.platform,
): Promise<WorkerProcess> {
  mkdirSync(dirname(logPath), { recursive: true });
  rotate(logPath);
  const [program, ...rest] = platform === "win32" ? argv : limitedArgv(argv, limits);
  const log = openSync(logPath, "w");
  let child: ChildProcess;
  try {
    child = spawn(program as string, rest, {
      env,
      stdio: ["ignore", log, log],
      detached: platform !== "win32",
      windowsHide: true,
    });
  } finally {
    closeSync(log);
  }
  const worker = new WorkerProcess(child, platform);
  await once(child, "spawn");
  return worker;
}
