//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The shell of a session that has one in the place of a worker.
 *
 * Port of `provide.uterm.cloudflare.do.ushell`. It is told what a worker is
 * told, and what it says is recorded and shown as a worker's output is. It
 * lives in the runtime's memory, and what it showed in the object's storage as
 * well: a runtime that is started while the browsers are still there goes on
 * with that, and with the line that was typed.
 *
 * Its commands get functions of their own, and neither the Worker's variables
 * nor its bindings.
 */

import { MAX_EVENT_DATA_CHARS } from "../defaults/defaults.ts";
import { UshellConnector } from "../shell/connector.ts";
import { RequestError, type Send, sendByFetch } from "../shell/web.ts";
import { leadsInside } from "./outbound.ts";
import { deleteKvSession, readKvSession } from "./registry.ts";
import type { Session } from "./session.ts";
import type { SessionState, Snapshot } from "./session-state.ts";
import { tellSession } from "./session-stub.ts";
import { deploymentCommands } from "./shell-commands.ts";
import { loadDecoder, reading, SHELL_PICTURES } from "./shell-media.ts";
import { monotonicNow, type NamedValues, type WorkerEnv, wallNow } from "./workerd.ts";

/** The most of the shell's output that goes into one frame, in characters: as much as an event keeps of it. */
export const SHELL_FRAME_CHARS = MAX_EVENT_DATA_CHARS;

/** What stands for the generation of a worker while the session's own shell runs. */
export const SHELL_GENERATION = "ushell";

/** Where one object finds another. Nobody looks at the host. */
const SESSIONS_URL = "https://sessions.invalid/";

/** Output, a frame's worth at a time. By characters, so that none is cut in two. */
const PIECES = new RegExp(`[^]{1,${SHELL_FRAME_CHARS}}`, "gu");

/**
 * How often the screen is put away while something moves on it, in seconds. The
 * rest of the time that is done with each output, of which there is one to a key.
 */
const PUT_AWAY_EVERY_S = 1;

/** What is answered for a session that is not there. */
const NOT_FOUND = 404;

/** What makes the requests of a shell that is kept to the internet. The refusal is worded as on the hosted server. */
export const sendOutside: Send = async (request) => {
  if (leadsInside(request.url)) {
    throw new RequestError("the address is internal or cannot be found (security.ushell_block_private_addresses)");
  }
  return await sendByFetch(request);
};

/** What the Worker is bound to, by name. The values are secrets, some of them. */
const namesOf = (env: WorkerEnv): Record<string, string> =>
  Object.fromEntries(Object.entries(env).map(([name, value]) => [name, typeof value === "object" ? "binding" : "set"]));

/** End a session for good, which its own object has to do. @returns Whether there was one. */
async function endSession(env: WorkerEnv, sessionId: string): Promise<boolean> {
  const listed = (await readKvSession(env.SESSION_REGISTRY, sessionId)) !== undefined;
  const response = await tellSession(env, SESSIONS_URL, sessionId, "end", { listed });
  if (response === undefined) {
    throw new Error("SESSION_RUNTIME DO binding not available");
  }
  if (response.status === NOT_FOUND) {
    return false;
  }
  if (!response.ok) {
    throw new Error(`${sessionId} answered ${response.status}`);
  }
  await deleteKvSession(env, sessionId);
  return true;
}

/** A shell, and the session that it runs in. */
export class SessionShell {
  readonly #session: Session;
  readonly #connector: UshellConnector;
  /** What was typed of a line when the screen was put away last. */
  #typed: string | undefined;
  #putAwayAt = Number.NEGATIVE_INFINITY;

  constructor(session: Session, storage: NamedValues) {
    const { env, config, state } = session;
    this.#session = session;
    this.#connector = new UshellConnector(state.workerId, {
      send: reading(config.security_ushell_block_private_addresses ? sendOutside : sendByFetch),
      codec: loadDecoder,
      pictureLimits: SHELL_PICTURES,
      commands: deploymentCommands({
        kv: env.SESSION_REGISTRY,
        storage,
        kill: (sessionId) => endSession(env, sessionId),
      }),
      context: namesOf(env),
      ready: () => session.later(this.#hear()),
    });
  }

  /** Greet whoever is there, who may still see something else. */
  async start(): Promise<void> {
    // What another shell showed is not its own.
    this.#session.state.snapshot = undefined;
    await this.#connector.start();
    await this.#hear();
    this.#repaint();
  }

  /**
   * Take the place of the shell of an earlier runtime.
   *
   * If that was cut off while something went on, everybody is shown a new
   * prompt. The screen first: the last of it may have been shown to some and
   * not have been put away.
   */
  goOn({ snapshot, typed }: SessionState): void {
    this.#connector.goOn(String(snapshot?.screen ?? ""), typed);
    this.#typed = typed;
    if (typed === undefined) {
      this.#repaint();
      this.#session.later(this.#hear());
    }
  }

  /** End it, with whatever it is doing. */
  stop(): void {
    void this.#connector.stop();
  }

  /** Take a frame that a worker would be sent. */
  async take(frame: Record<string, unknown>): Promise<void> {
    const { state } = this.#session;
    switch (frame.type) {
      case "input":
        this.#say(await this.#connector.handleInput(String(frame.data)));
        break;
      case "control":
        // What waited while the browsers could not follow.
        await this.#connector.handleControl(String(frame.action));
        await this.#hear();
        break;
      case "snapshot_req":
        this.#session.publish(this.#screen());
        break;
      case "analyze_req":
        state.analysis = await this.#connector.getAnalysis();
        this.#session.publish({ type: "analysis", formatted: state.analysis, ts: wallNow() });
        break;
    }
  }

  /** Clear the screen, and the line that is typed there. */
  async clear(): Promise<void> {
    this.#say(await this.#connector.clear());
  }

  /** Pass on what waits to be said. */
  async #hear(): Promise<void> {
    this.#say(await this.#connector.pollMessages());
  }

  #screen(): Snapshot {
    return { ...this.#connector.snapshot(), type: "snapshot" };
  }

  /** Show every browser the screen as it is. */
  #repaint(): void {
    this.#session.broadcast(this.#screen() as Record<string, unknown>);
  }

  #say(messages: readonly Record<string, unknown>[]): void {
    const printed = messages.filter(({ type }) => type === "term");
    if (printed.length === 0 || this.#session.shell !== this) {
      return;
    }
    for (const { data } of printed) {
      for (const [piece] of String(data).matchAll(PIECES)) {
        this.#session.publish({ type: "term", data: piece, ts: wallNow() });
      }
    }
    // Only now: who could not follow until then was sent the screen from before it.
    const screen = this.#screen();
    this.#session.state.showing(screen);
    const { typed } = this.#connector;
    const now = monotonicNow();
    if (typed !== undefined || this.#typed !== undefined || now - this.#putAwayAt >= PUT_AWAY_EVERY_S) {
      this.#typed = typed;
      this.#putAwayAt = now;
      this.#session.state.putAway(screen, typed);
    }
  }
}
