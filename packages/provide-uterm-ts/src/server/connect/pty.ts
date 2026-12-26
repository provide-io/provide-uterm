//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A program on a terminal of this machine's. */

import { userInfo } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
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
  const own = userInfo();
  const entry: PasswdEntry = {
    uid: own.uid,
    gid: own.gid,
    home: own.homedir,
    shell: String(own.shell),
    name: own.username,
  };
  const only = (is: boolean): PasswdEntry => {
    if (!is) {
      throw new ConnectorRefusedError(OTHER_ACCOUNT);
    }
    return entry;
  };
  // Running as itself is no privilege it gives away, whoever it is.
  return new UidMap({
    allowRoot: true,
    passwd: { byName: (name) => only(name === own.username), byUid: (uid) => only(uid === own.uid) },
  });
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
   * @throws {ConnectorRefusedError} When it should run as somebody else, or
   *   with the capture library, which needs what this server does not have.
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
   * The screen, as a hub takes it. The library's says `false` where there is no
   * prompt and names the cursor's place otherwise, as the reference's does, and
   * a hub refuses that.
   */
  protected override snapshot(): ConnectorMessage {
    return { ...super.snapshot(), cursor: { x: 0, y: 0 }, prompt_detected: null };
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
