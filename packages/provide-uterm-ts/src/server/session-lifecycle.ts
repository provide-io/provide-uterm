//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Sessions coming, changing and going while the server runs.
 *
 * Port of the write half of `provide.uterm.server.registry.SessionRegistry`.
 * {@link SessionRegistry} holds what the sessions are and
 * {@link SessionRuntimes} runs them; what has to happen to both, in which
 * order, is here.
 *
 * An id is held from the moment its session is taken away until that has
 * stopped and its recording is put aside, so that the next session of the name
 * is neither served the old one's recording nor written into by it.
 */

import type { CaptureRecord, CaptureStateStore } from "../capturestate/index.ts";
import { EgressBlockedError, type Resolver } from "../egress/index.ts";
import type { InputMode } from "../hub/index.ts";
import { retireRecording } from "../recording/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { within } from "./connect/byte-reader.ts";
import { changeFromBody, SessionValidationError, sessionFromBody } from "./session-body.ts";
import { assertSessionEgressAllowed } from "./session-egress.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { SessionRuntimes } from "./session-runtime.ts";
import type { SessionDefinition, SessionRuntimeStatus } from "./session-status.ts";

/** How long a new session waits for the last one of its name to be gone. */
export const RESERVED_ID_WAIT_MS = 15_000;

/** How long a session that is taken away has to stop. */
export const REMOVAL_STOP_TIMEOUT_MS = 10_000;

/** How long an ephemeral session waits for a browser to come back. */
export const EPHEMERAL_GRACE_MS = 5_000;

/** There can be no such session now. */
export class SessionConflictError extends Error {}

/** No session has that id. */
export class UnknownSessionError extends Error {
  constructor(sessionId: string) {
    super(`unknown session: ${sessionId}`);
  }
}

/** What a {@link SessionLifecycle} works on, and by which rules. */
export interface SessionLifecycleOptions {
  registry: SessionRegistry;
  hub: SessionHub;
  runtimes: SessionRuntimes;
  /** `server.max_sessions`. No limit unless given. */
  maxSessions?: number | undefined;
  /** `security.default_session_visibility`: who sees a session that does not say. */
  defaultVisibility?: string | undefined;
  /** `security.block_private_connector_targets`. */
  blockPrivateConnectorTargets?: boolean | undefined;
  resolve?: Resolver | undefined;
  /** Where captured sessions are kept over a restart, if they are. */
  captureState?: CaptureStateStore | undefined;
  /** Wall seconds. */
  now?: (() => number) | undefined;
  logger?: Logger | undefined;
  reservedIdWaitMs?: number | undefined;
  removalStopTimeoutMs?: number | undefined;
  ephemeralGraceMs?: number | undefined;
}

export class SessionLifecycle {
  /** Told as a session goes, in the same step: no other can have its id yet. */
  readonly onRemoved: ((sessionId: string) => void)[] = [];
  /** Told in the same step as a session is there. */
  readonly onCreated: ((sessionId: string) => void)[] = [];
  /** Told in the same step as a session is somebody else's, or is seen by others. */
  readonly onChanged: ((sessionId: string) => void)[] = [];
  readonly #options: SessionLifecycleOptions;
  readonly #registry: SessionRegistry;
  readonly #hub: SessionHub;
  readonly #runtimes: SessionRuntimes;
  readonly #logger: Logger;
  /** The ids that are held, each until its promise resolves. */
  readonly #retiring = new Map<string, Promise<void>>();
  /** The ephemeral sessions that wait for a browser. */
  readonly #lingering = new Map<string, ReturnType<typeof setTimeout>>();

  constructor(options: SessionLifecycleOptions) {
    this.#options = options;
    this.#registry = options.registry;
    this.#hub = options.hub;
    this.#runtimes = options.runtimes;
    this.#logger = options.logger ?? getLogger("provide.uterm.server.registry");
  }

  #definition(sessionId: string): SessionDefinition {
    const definition = this.#registry.definition(sessionId);
    if (definition === undefined) {
      throw new UnknownSessionError(sessionId);
    }
    return definition;
  }

  #status(sessionId: string): SessionRuntimeStatus {
    this.#definition(sessionId);
    return this.#registry.status(sessionId) as SessionRuntimeStatus;
  }

  /** @throws {SessionValidationError} When a session may not go where it is pointed. */
  async #mayReach(connectorType: string, config: Readonly<Record<string, unknown>>): Promise<void> {
    const { blockPrivateConnectorTargets: blockPrivate = false, resolve } = this.#options;
    try {
      await assertSessionEgressAllowed(connectorType, config, { blockPrivate, ...(resolve && { resolve }) });
    } catch (error) {
      if (!(error instanceof EgressBlockedError || error instanceof TypeError)) throw error;
      throw new SessionValidationError(error.message, { cause: error });
    }
  }

  #hasRoom(): void {
    const { maxSessions } = this.#options;
    if (maxSessions !== undefined && this.#registry.size >= maxSessions) {
      throw new SessionConflictError(`session limit reached: max_sessions=${maxSessions}`);
    }
  }

  /**
   * Hold `sessionId` for a new session, once the last one of that name is gone.
   *
   * A teardown is waited for because names come back quickly: a client that
   * restarts deletes its session and creates it again.
   *
   * @returns What lets go of it.
   */
  async #reserve(sessionId: string): Promise<() => void> {
    const deadline = performance.now() + (this.#options.reservedIdWaitMs ?? RESERVED_ID_WAIT_MS);
    for (;;) {
      this.#hasRoom();
      if (this.#registry.definition(sessionId) !== undefined) {
        throw new SessionConflictError(`session already exists: ${sessionId}`);
      }
      const held = this.#retiring.get(sessionId);
      if (held === undefined) {
        return this.#hold(sessionId);
      }
      const isFree = held.then(() => true);
      if ((await within(isFree, Math.max(0, deadline - performance.now()))) === undefined) {
        throw new SessionConflictError(`session is being deleted: ${sessionId}`);
      }
    }
  }

  #hold(sessionId: string): () => void {
    let free!: () => void;
    const held = new Promise<void>((resolve) => {
      free = resolve;
    });
    this.#retiring.set(sessionId, held);
    return () => {
      this.#retiring.delete(sessionId);
      free();
    };
  }

  /**
   * Add a session, and start it if it asks for that.
   *
   * @param options.dials Whether it has a connector that goes somewhere. The
   *   program that shares a session by a tunnel comes here instead.
   * @throws {SessionValidationError} When `payload` is no session.
   * @throws {SessionConflictError} When there is one of that name, or no room.
   */
  async create(
    payload: Readonly<Record<string, unknown>>,
    { dials = true }: { dials?: boolean } = {},
  ): Promise<SessionRuntimeStatus> {
    const createdAt = new Date(Math.trunc((this.#options.now ?? (() => Date.now() / 1000))() * 1000)).toISOString();
    const definition = sessionFromBody(payload, this.#options.defaultVisibility ?? "public", createdAt);
    const sessionId = definition.session_id;
    if (dials) {
      await this.#mayReach(definition.connector_type, definition.connector_config);
    }
    const release = await this.#reserve(sessionId);
    try {
      // A recording left under this id, by a session from before a restart,
      // is not this one's: put aside before anybody can ask for it.
      await retireRecording(this.#runtimes.recordingStore, sessionId);
      this.#hasRoom();
      this.#add(definition);
    } finally {
      release();
    }
    // Kept from here on, though not written yet: a removal meanwhile ends it.
    const written = this.#options.captureState?.begin(definition);
    if (definition.connector_type === "external") await this.#hub.setInputMode(sessionId, "hijack");
    if (definition.auto_start) {
      void this.#runtimes.start(sessionId);
    }
    await written;
    return this.#status(sessionId);
  }

  #add(definition: SessionDefinition): void {
    this.#registry.add(definition);
    for (const told of this.onCreated) {
      told(definition.session_id);
    }
  }

  /**
   * Take a captured session up again after a restart, as its file has it.
   *
   * Its recording is its own, and goes on. It is started with those of the
   * configuration.
   *
   * @returns False when there is one of its name or no room: its file is left for the next start.
   */
  adopt(record: CaptureRecord): boolean {
    const { definition } = record;
    const { captureState, maxSessions } = this.#options;
    const { session_id: sessionId } = definition;
    if (captureState === undefined || this.#registry.definition(sessionId) !== undefined) {
      return false;
    }
    if (maxSessions !== undefined && this.#registry.size >= maxSessions) {
      this.#logger.warn({ session_id: sessionId, reason: "session_limit" }, "capture_state_restore_skipped");
      return false;
    }
    captureState.adopt(record);
    this.#add(definition);
    return true;
  }

  /**
   * Change what may change of a session.
   *
   * @throws {SessionValidationError} When it could not be that, or its
   *   connector cannot; then nothing has changed.
   * @throws {UnknownSessionError} When there is none.
   */
  async update(
    sessionId: string,
    payload: Readonly<Record<string, unknown>>,
    { allowOwnerChange = false }: { allowOwnerChange?: boolean } = {},
  ): Promise<SessionRuntimeStatus> {
    const before = this.#definition(sessionId);
    const { input_mode: mode, ...change } = changeFromBody(payload, before, allowOwnerChange);
    if (mode === undefined && Object.keys(change).length === 0) {
      return this.#status(sessionId);
    }
    await this.#mayReach(before.connector_type, change.connector_config ?? before.connector_config);
    // Read again: it may have changed, or gone, while a name was looked up.
    const changed = { ...this.#definition(sessionId), ...change };
    if (change.connector_config !== undefined) {
      try {
        this.#runtimes.reconfigure(changed);
      } catch (error) {
        if (!(error instanceof Error)) throw error;
        throw new SessionValidationError(`connector_config rejected: ${error.message}`, { cause: error });
      }
    }
    this.#registry.replace(changed);
    if (change.owner !== undefined || change.visibility !== undefined) {
      for (const told of this.onChanged) {
        told(sessionId);
      }
    }
    await this.#options.captureState?.saveDefinition(changed);
    return mode === undefined ? this.#status(sessionId) : this.setMode(sessionId, mode);
  }

  /**
   * Move a session between `open` and `hijack`.
   *
   * Three hold the mode and all are told: the connector, the definition and
   * the hub, whose copy is what a lease is refused against. Opening a session
   * takes away whatever lease there is first, or its holder would go on
   * believing that nobody else types.
   */
  async setMode(sessionId: string, requested: InputMode): Promise<SessionRuntimeStatus> {
    const definition = this.#definition(sessionId);
    const mode = definition.connector_type === "external" ? "hijack" : requested;
    if (mode === "open") {
      await this.#hub.forceReleaseHijack(sessionId);
    }
    await this.#runtimes.setMode(sessionId, mode);
    this.#registry.setInputMode(sessionId, mode);
    await this.#hub.setInputMode(sessionId, mode);
    await this.#options.captureState?.saveDefinition(this.#definition(sessionId));
    return this.#status(sessionId);
  }

  /** Take a session away. Nothing to do when another call is at it. */
  async remove(sessionId: string): Promise<void> {
    if (this.#registry.definition(sessionId) === undefined) {
      return;
    }
    clearTimeout(this.#lingering.get(sessionId));
    this.#lingering.delete(sessionId);
    this.#registry.remove(sessionId);
    for (const told of this.onRemoved) {
      told(sessionId);
    }
    const release = this.#hold(sessionId);
    try {
      const timeoutMs = this.#options.removalStopTimeoutMs ?? REMOVAL_STOP_TIMEOUT_MS;
      const stopped = this.#runtimes.stop(sessionId).then(() => true);
      if ((await within(stopped, timeoutMs)) === undefined) {
        // One that hangs must not keep the name for ever. What it still had
        // to write is lost with the end of its recording.
        this.#logger.warn({ session_id: sessionId, timeout_ms: timeoutMs }, "session_removal_stop_timed_out");
        stopped.catch(() => undefined);
      }
    } finally {
      this.#runtimes.forget(sessionId);
      try {
        // After the stop, whose last screen this keeps.
        await this.#options.captureState?.end(sessionId);
        await retireRecording(this.#runtimes.recordingStore, sessionId);
      } finally {
        release();
      }
    }
  }

  /**
   * The last browser of a session has gone. An ephemeral one goes with it,
   * unless a browser is back soon: a page that is reloaded leaves and returns.
   */
  browsersGone(sessionId: string): void {
    if (this.#registry.definition(sessionId)?.ephemeral !== true) {
      return;
    }
    clearTimeout(this.#lingering.get(sessionId));
    const timer = setTimeout(() => {
      this.#lingering.delete(sessionId);
      if ((this.#hub.registry.get(sessionId)?.browsers.size ?? 0) === 0) {
        this.remove(sessionId).catch((error: unknown) =>
          this.#logger.warn({ session_id: sessionId, error: diagnosticCode(error) }, "session_removal_failed"),
        );
      }
    }, this.#options.ephemeralGraceMs ?? EPHEMERAL_GRACE_MS);
    this.#lingering.set(sessionId, timer);
  }

  /** Say whether the program that shares a session by a tunnel is there. */
  setTunnelConnected(sessionId: string, connected: boolean): void {
    this.#runtimes.setTunnelConnected(sessionId, connected);
  }

  /** Begin a session. It is `starting` at once, and up some time after. */
  start(sessionId: string): SessionRuntimeStatus {
    this.#definition(sessionId);
    void this.#runtimes.start(sessionId);
    return this.#status(sessionId);
  }

  async stop(sessionId: string): Promise<SessionRuntimeStatus> {
    this.#definition(sessionId);
    await this.#runtimes.stop(sessionId);
    return this.#status(sessionId);
  }

  async restart(sessionId: string): Promise<SessionRuntimeStatus> {
    await this.stop(sessionId);
    return this.start(sessionId);
  }

  async clear(sessionId: string): Promise<SessionRuntimeStatus> {
    this.#definition(sessionId);
    await this.#runtimes.clear(sessionId);
    return this.#status(sessionId);
  }

  /** What a session's connector says of itself. */
  analyze(sessionId: string): Promise<string> {
    return this.#runtimes.analyze(sessionId);
  }

  /** Write an event into a session's recording, while it records. */
  record(sessionId: string, event: string, data: Record<string, unknown>): Promise<void> {
    return this.#runtimes.recordEvent(sessionId, event, data);
  }

  /** Forget what is waiting to happen. */
  close(): void {
    for (const timer of this.#lingering.values()) {
      clearTimeout(timer);
    }
    this.#lingering.clear();
  }
}
