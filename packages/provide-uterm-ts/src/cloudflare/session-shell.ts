//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The shell of a session that has one in the place of a worker.
 *
 * Port of `provide.uterm.cloudflare.do.ushell`. It is told what a worker is
 * told, and what it says is recorded and shown as a worker's output is. It
 * lives in the runtime's memory: the next runtime has another one, and what was
 * typed of a line is forgotten.
 *
 * Its commands get functions of their own, and neither the Worker's variables
 * nor its bindings.
 */

import { MAX_EVENT_DATA_CHARS } from "../defaults/defaults.ts";
import { UshellConnector } from "../shell/connector.ts";
import { PROMPT } from "../shell/output.ts";
import { RequestError, type Send, sendByFetch } from "../shell/web.ts";
import { leadsInside } from "./outbound.ts";
import { deleteKvSession, readKvSession } from "./registry.ts";
import type { Session } from "./session.ts";
import type { Snapshot } from "./session-state.ts";
import { tellSession } from "./session-stub.ts";
import { deploymentCommands } from "./shell-commands.ts";
import { loadDecoder, reading, SHELL_PICTURES } from "./shell-media.ts";
import { type NamedValues, type WorkerEnv, wallNow } from "./workerd.ts";

/** The most of the shell's output that goes into one frame, in characters: as much as an event keeps of it. */
export const SHELL_FRAME_CHARS = MAX_EVENT_DATA_CHARS;

/** Where one object finds another. Nobody looks at the host. */
const SESSIONS_URL = "https://sessions.invalid/";

/** Output, a frame's worth at a time. By characters, so that none is cut in two. */
const PIECES = new RegExp(`[^]{1,${SHELL_FRAME_CHARS}}`, "gu");

/** How many of the last events are looked at for the last output. */
const RECENT_EVENTS = 10;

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
  /** Whether an earlier runtime had one, of which the browsers show the last output. */
  #goesOn: boolean;

  /** @param goesOn Whether the browsers were greeted by an earlier runtime. */
  constructor(session: Session, storage: NamedValues, goesOn: boolean) {
    const { env, config, state } = session;
    this.#session = session;
    this.#goesOn = goesOn;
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
    void this.#connector.start();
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
        this.#goOn();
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
    this.#goesOn = false;
    this.#say(await this.#connector.clear());
  }

  /** Show a new prompt if part of a line was typed before this runtime, which nobody knows any more. */
  #goOn(): void {
    if (!this.#goesOn) {
      return;
    }
    this.#goesOn = false;
    const { store, workerId } = this.#session.state;
    const events = store.listEventsSince(workerId, store.currentEventSeq(workerId) - RECENT_EVENTS);
    const last = events.findLast(({ type }) => type === "term")?.data as { data?: unknown } | undefined;
    if (!String(last?.data).endsWith(PROMPT)) {
      this.#say([{ type: "term", data: `\r\n${PROMPT}` }]);
    }
  }

  /** Pass on what waits to be said. */
  async #hear(): Promise<void> {
    // Whoever is there from before was greeted before.
    const wasGreeted = this.#goesOn;
    const messages = await this.#connector.pollMessages();
    this.#say(wasGreeted ? [] : messages);
  }

  #screen(): Snapshot {
    return { ...this.#connector.snapshot(), type: "snapshot" };
  }

  #say(messages: readonly Record<string, unknown>[]): void {
    for (const { data } of messages.filter(({ type }) => type === "term")) {
      for (const [piece] of String(data).matchAll(PIECES)) {
        this.#session.publish({ type: "term", data: piece, ts: wallNow() });
      }
    }
    // Only now: who could not follow until then was sent the screen from before it.
    this.#session.state.showing(this.#screen());
  }
}
