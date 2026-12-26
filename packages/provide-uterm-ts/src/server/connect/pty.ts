//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A program on a terminal of this machine's. */

import { access, constants, stat } from "node:fs/promises";
import { constants as osConstants, userInfo } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
import { getSystemErrorMessage } from "node:util";
import { ConnectorRefusedError, type SessionConnector } from "../../connectors/index.ts";
import {
  type ConnectorMessage,
  childEnvironment,
  type PasswdEntry,
  PtyConnector,
  spawnNodePty,
  UidMap,
} from "../../pty/index.ts";

/** How often, and how many times, a program that was told to stop is looked for. */
const STOP_POLL_MS = 10;
const STOP_POLLS = 50;

const OTHER_ACCOUNT = "this server runs a session as its own account and no other";

/** The one account a session can be: the server's own. */
function ownAccount(): UidMap {
  // A session without a requested account needs no access to the user database.
  const only = (key: "username" | "uid", requested: string | number): PasswdEntry => {
    const own = userInfo();
    if (own[key] !== requested) {
      throw new ConnectorRefusedError(OTHER_ACCOUNT);
    }
    return { uid: own.uid, gid: own.gid, home: own.homedir, shell: String(own.shell), name: own.username };
  };
  // Running as itself is no privilege it gives away, whoever it is.
  return new UidMap({
    allowRoot: true,
    passwd: { byName: (name) => only("username", name), byUid: (uid) => only("uid", uid) },
  });
}

/**
 * Look at `command` before a terminal is made for it: in there, nobody could
 * tell its refusal from what a program says.
 *
 * @throws {ConnectorRefusedError} When it is not there, or not to be run.
 */
async function assertRunnable(command: string): Promise<void> {
  let why: number;
  try {
    await access(command, constants.X_OK);
    if ((await stat(command)).isFile()) {
      return;
    }
    why = -osConstants.errno.EACCES;
  } catch (error) {
    why = (error as { errno: number }).errno;
  }
  throw new ConnectorRefusedError(`cannot run ${command}: ${getSystemErrorMessage(why)}`);
}

/** Whether a process is there. */
function runs(pid: number): boolean {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
}

/** The program a session runs, started and stopped here. */
export class HostedPty extends PtyConnector implements SessionConnector {
  readonly #config: Readonly<Record<string, unknown>>;
  #pid: number | undefined;

  constructor(sessionId: string, displayName: string, config: Record<string, unknown>) {
    super(sessionId, displayName, config);
    this.#config = config;
  }

  /**
   * @throws {ConnectorRefusedError} When it cannot be run, or should be as
   *   somebody else, or with the capture library, which needs what this
   *   server does not have.
   */
  async start(): Promise<void> {
    if (this.#config.username && this.#config.password) {
      throw new ConnectorRefusedError("this server does not sign sessions in through PAM");
    }
    if (this.inject) {
      throw new ConnectorRefusedError("this server has no capture library to inject");
    }
    const user = this.childUser(ownAccount());
    if (user !== undefined && user.gid !== userInfo().gid) {
      throw new ConnectorRefusedError(OTHER_ACCOUNT);
    }
    await assertRunnable(this.command);
    const backend = await spawnNodePty({
      command: this.command,
      args: this.args,
      // A viewer sees what the program prints, not what was typed at it.
      echo: false,
      cols: this.cols,
      rows: this.rows,
      env: childEnvironment(process.env, { user, configured: this.#config.env as Record<string, string> | undefined }),
    });
    this.#pid = backend.pid;
    this.attach(backend);
  }

  /**
   * The screen, as a hub takes it. The library names the cursor's place
   * otherwise, as the reference does.
   */
  protected override snapshot(): ConnectorMessage {
    return { ...super.snapshot(), cursor: { x: 0, y: 0 } };
  }

  /** End the program: asked first, and then not asked. */
  override async stop(): Promise<void> {
    await super.stop();
    const pid = this.#pid;
    this.#pid = undefined;
    if (pid === undefined) {
      return;
    }
    for (let looked = 0; looked < STOP_POLLS && runs(pid); looked++) {
      await delay(STOP_POLL_MS);
    }
    if (runs(pid)) {
      process.kill(pid, "SIGKILL");
    }
  }
}
