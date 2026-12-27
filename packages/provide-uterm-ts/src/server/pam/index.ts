//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Turns the logins that `pam_uterm.so` tells of into sessions.
 *
 * Port of `provide.uterm.server.pam_integration`. It does nothing without
 * `pam.notify_socket`. In capture mode a session is the terminal of the login
 * itself; otherwise, with `pam.auto_session`, it is a shell beside it.
 */

import { userInfo } from "node:os";
import { startTicksOf } from "../../capturestate/index.ts";
import type { PamEvent } from "../../pty/index.ts";
import { diagnosticCode } from "../../telemetry/error-code.ts";
import { captureDirectory, isCaptureSocketAllowed } from "../capture-state.ts";
import { type AppServices, outboundWay, type ServerFeature, type Stop, settingsOf } from "../feature.ts";
import { recordedLogins, trustedOwners } from "./adopt.ts";
import { listenForLogins } from "./listener.ts";
import { loginKey, loginSessionId, OpenLogins } from "./logins.ts";
import { askForOwner, HookError, type OwnerAnswer } from "./owner.ts";
import { type Bridge, Relay } from "./relay.ts";
import type { PamSettings } from "./settings.ts";

/** What a login runs beside it when nothing is configured. */
const SHELL = "/bin/bash";

const HOOK_FAILED = "pam_capture_owner_hook_failed_total";
const HOOK_SUCCEEDED = "pam_capture_owner_hook_success_total";

const nothing = async () => undefined;

/** The sessions of the logins of this machine. */
export class LoginSessions {
  readonly #app: AppServices;
  readonly #pam: PamSettings;
  readonly #logins: OpenLogins;
  readonly #relay: Relay | undefined;
  /** The terminals that are shown on the relay, by session. */
  readonly #bridges = new Map<string, Bridge>();
  /** What is being done for each login, here and at the relay. A close must not overtake its open. */
  readonly #turns = new Map<string, Promise<void>>();
  /** What no login waits for: the owner's service, and the relay. */
  readonly #beside = new Set<Promise<void>>();
  readonly #over = new AbortController();

  constructor(app: AppServices) {
    this.#app = app;
    this.#pam = settingsOf<PamSettings>(app, "pam");
    this.#logins = new OpenLogins(startTicksOf, () => app.hub.monotonic());
    const { relay_url: url, relay_token: token } = this.#pam;
    this.#relay = url && token ? new Relay({ ...this.#way(), url, token }, app.hub) : undefined;
  }

  #way() {
    return { ...outboundWay(this.#app), signal: this.#over.signal };
  }

  /** Do what an event asks for, after what the ones before it of the same login did. */
  handle(event: PamEvent): Promise<void> {
    const { username, tty, pid, mode } = event;
    this.#app.hub.logger.info({ event: event.event, username, tty, pid, mode }, "pam_event");
    return event.event === "open" ? this.#open(event, false) : this.#close(event);
  }

  /** Take up the logins that opened while no server heard of them. */
  async adopt(): Promise<void> {
    const directory = captureDirectory(this.#pam);
    if (this.#pam.mode !== "capture" || directory === undefined) {
      return;
    }
    const owners = trustedOwners(process.geteuid?.());
    for (const login of await recordedLogins(directory, owners, startTicksOf, this.#app.hub.logger)) {
      await this.#open(login, true);
    }
  }

  /** End what goes on beside the sessions. They stay: their logins go on. */
  async end(): Promise<void> {
    this.#over.abort(new Error("the server ends"));
    await Promise.all([...[...this.#bridges.values()].map((bridge) => bridge.stop()), ...this.#beside]);
  }

  async #inTurn<T>(where: "here" | "relay", event: PamEvent, work: () => Promise<T>): Promise<T> {
    const key = `${where} ${loginKey(event)}`;
    const done = (this.#turns.get(key) ?? Promise.resolve()).then(work);
    const turn = done.then(nothing, nothing);
    this.#turns.set(key, turn);
    try {
      return await done;
    } finally {
      if (this.#turns.get(key) === turn) {
        this.#turns.delete(key);
      }
    }
  }

  /** Do something that nobody waits for before the end. It has to deal with what goes wrong. */
  #doBeside(work: Promise<void>): void {
    const doing = work.finally(() => this.#beside.delete(doing));
    this.#beside.add(doing);
  }

  async #open(event: PamEvent, adopted: boolean): Promise<void> {
    const name = `${event.username} (${event.tty || "pam"})`;
    const socket = this.#pam.mode === "capture" ? event.captureSocket : undefined;
    const made = await this.#inTurn("here", event, async () => {
      if (adopted && this.#app.registry.definition(loginSessionId(event, startTicksOf)) !== undefined) {
        // Restored with its screen and its owner, or just opened. Its close is
        // still to come, when nothing tells the id any more.
        this.#logins.open(event);
        return undefined;
      }
      const sessionId = this.#logins.open(event);
      const session = socket === undefined ? this.#shellBeside(event, name) : this.#terminalOf(event, name, socket);
      return { sessionId, isThere: session !== undefined && (await this.#create(sessionId, session)) };
    });
    if (made === undefined) {
      return;
    }
    const { sessionId, isThere } = made;
    if (isThere && socket !== undefined && this.#pam.capture_owner === "hook") {
      this.#doBeside(this.#resolveOwner(event, sessionId, adopted));
    }
    this.#tellRelay(event, async (relay) => {
      if (isThere) {
        await this.#showOnRelay(relay, event, sessionId, name, socket === undefined);
      }
    });
  }

  /** Pass an event on to the relay, if there is one, and then do `more` with it. */
  #tellRelay(event: PamEvent, more: (relay: Relay) => Promise<void> = nothing): void {
    const relay = this.#relay;
    if (relay !== undefined) {
      this.#doBeside(
        this.#inTurn("relay", event, async () => {
          await relay.forward(event);
          await more(relay);
        }),
      );
    }
  }

  async #close(event: PamEvent): Promise<void> {
    this.#tellRelay(event);
    await this.#inTurn("here", event, async () => {
      const sessionId = this.#logins.close(event);
      const bridge = this.#bridges.get(sessionId);
      this.#bridges.delete(sessionId);
      await bridge?.stop();
      await this.#app.sessions.remove(sessionId);
      this.#app.hub.logger.info({ session_id: sessionId }, "pam_session_closed");
    });
  }

  async #create(sessionId: string, session: Record<string, unknown>): Promise<boolean> {
    const { logger } = this.#app.hub;
    try {
      await this.#app.sessions.create({
        ...session,
        session_id: sessionId,
        // One viewer types at a time, if there is any way to type.
        input_mode: "hijack",
        auto_start: true,
        // It ends with the login, not when its last viewer leaves.
        ephemeral: false,
        visibility: "operator",
        tenant_id: this.#pam.tenant_id,
      });
    } catch (error) {
      logger.warn({ session_id: sessionId, error: diagnosticCode(error) }, "pam_session_create_failed");
      return false;
    }
    logger.info({ session_id: sessionId }, "pam_session_created");
    return true;
  }

  /** The login's own terminal, or nothing when its socket is not where sockets may be. */
  #terminalOf({ username }: PamEvent, name: string, socket: string): Record<string, unknown> | undefined {
    return isCaptureSocketAllowed(socket, this.#pam, this.#app.hub.logger)
      ? {
          display_name: `${name} [live]`,
          connector_type: "pty_capture",
          connector_config: { socket_path: socket },
          tags: ["pam", "capture", username],
          owner: this.#pam.capture_owner === "pam_user" ? username : null,
        }
      : undefined;
  }

  /** A shell of its own for whoever logged in, if there is to be one. */
  #shellBeside({ username }: PamEvent, name: string): Record<string, unknown> | undefined {
    if (!this.#pam.auto_session) {
      return undefined;
    }
    if (username !== userInfo().username) {
      const reason = "this server runs a session as its own account and no other";
      this.#app.hub.logger.warn({ username, reason }, "pam_auto_session_refused");
      return undefined;
    }
    return {
      display_name: name,
      connector_type: "pty",
      connector_config: { command: this.#pam.auto_session_command || SHELL, username, inject: false },
      tags: ["pam", "notify", username],
    };
  }

  async #resolveOwner(event: PamEvent, sessionId: string, adopted: boolean): Promise<void> {
    const { hub, sessions } = this.#app;
    const endpoint = {
      ...this.#way(),
      // The schema wants both with this kind of owner.
      url: this.#pam.capture_owner_hook_url as string,
      secret: this.#pam.capture_owner_hook_secret,
      timeoutS: this.#pam.capture_owner_hook_timeout_s,
      now: () => Math.floor(this.#app.clock()),
    };
    let answer: OwnerAnswer;
    try {
      answer = await askForOwner(endpoint, sessionId, event, adopted);
      if (Object.keys(answer).length === 0) {
        // Nobody owns it, and that is the service's word.
        return;
      }
      await sessions.update(sessionId, { ...answer }, { allowOwnerChange: true });
    } catch (error) {
      // What else goes wrong is most likely that the login has ended meanwhile.
      const reason = error instanceof HookError ? error.reason : "not_changed";
      hub.logger.warn({ session_id: sessionId, reason }, "pam_capture_owner_hook_failed");
      hub.store.metric(HOOK_FAILED);
      return;
    }
    hub.logger.info({ session_id: sessionId }, "pam_capture_owner_hook_resolved");
    hub.store.metric(HOOK_SUCCEEDED);
  }

  async #showOnRelay(relay: Relay, event: PamEvent, sessionId: string, name: string, writable: boolean) {
    let bridge: Bridge;
    try {
      bridge = await relay.bridge(sessionId, name, writable);
    } catch (error) {
      this.#app.hub.logger.warn({ session_id: sessionId, error: diagnosticCode(error) }, "pam_tunnel_start_failed");
      return;
    }
    if (this.#over.signal.aborted || !this.#logins.has(event, sessionId)) {
      // The login closed while the tunnel was made.
      await bridge.stop();
      return;
    }
    this.#bridges.set(sessionId, bridge);
  }
}

/** Listen for logins, and take up those that were missed. */
export async function serveLogins(app: AppServices): Promise<Stop> {
  const { notify_socket: path, auto_session: shells } = settingsOf<PamSettings>(app, "pam");
  const { logger } = app.hub;
  if (!path) {
    return nothing;
  }
  if (shells) {
    logger.warn({}, "pam_auto_session_own_account_only");
  }
  const logins = new LoginSessions(app);
  let deaf: Stop;
  try {
    deaf = await listenForLogins(path, (event) => logins.handle(event), logger);
  } catch (error) {
    logger.error({ socket: path, error: diagnosticCode(error) }, "pam_integration_failed");
    return nothing;
  }
  logger.info({ socket: path }, "pam_integration_started");
  // Listening already, so that no login falls between the two.
  await logins.adopt();
  return async () => {
    await logins.end();
    await deaf();
    // For what was still heard meanwhile.
    await logins.end();
  };
}

export const PAM_LOGINS: ServerFeature = { services: [serveLogins] };
