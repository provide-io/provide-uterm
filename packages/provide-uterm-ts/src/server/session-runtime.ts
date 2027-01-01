//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Bringing sessions up, keeping them up, and reporting honestly meanwhile.
 *
 * Port of `provide.uterm.server.runtime.HostedSessionRuntime`, and of the part
 * of `SessionRegistry` that runs things.
 *
 * ## What a session's state says
 *
 * `running` claims the connector was built from the definition, started, and
 * joined to the hub as the session's worker. `connected` claims that worker is
 * attached: the hub holds its connection, will pause it for a lease, and can
 * ask it for a screen. The two part between attempts: `error` is where a
 * session is that will be tried again, and `starting` where it is tried.
 *
 * ## What is tried again
 *
 * A host that is down may come up, so a start that fails is tried again, ever
 * less often, until somebody stops the session. What the session asks for and
 * may not have, or no connector can make sense of, will not get better: it
 * comes to rest as `stopped`, with the reason in `last_error`. That field is
 * what tells it from a session nobody started.
 *
 * A session whose connection the hub ended comes back by itself, with the
 * connector it had. It does not when another worker took its place, since the
 * two would displace each other for ever, nor when its program or its peer
 * ended: to run that again would be a second command, which nobody has asked
 * for.
 */

import { setTimeout as delay } from "node:timers/promises";
import type { PatternDetector } from "../annotation/index.ts";
import { type CaptureStateStore, keeperOf, type ScreenKeeper } from "../capturestate/index.ts";
import {
  buildConnector,
  ConnectorRefusedError,
  pyTruthy,
  type SessionConnector,
  type WorkerMessage,
} from "../connectors/index.ts";
import { EgressBlockedError } from "../egress/index.ts";
import type { InputMode } from "../hub/index.ts";
import { NullRecordingStore, type RecordingStore } from "../recording/index.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import type { Send } from "../shell/web.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { within } from "./connect/byte-reader.ts";
import { errorText } from "./error-text.ts";
import { ExternalRecording } from "./external-recording.ts";
import type { SessionHub } from "./session-hub.ts";
import { type RecordingSettings, recordingSettingsFrom, SessionRecording } from "./session-recording.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { SessionDefinition, SessionRuntimeState, SessionRuntimeStatus } from "./session-status.ts";
import { type AttachedWorker, attachConnector, untilAborted } from "./worker-attach.ts";

/** How long to wait before each further attempt, staying on the last. */
export const RETRY_BACKOFF_MS: readonly number[] = [250, 500, 1000, 2000, 5000];

/** How long a shutdown waits for a connector that is still starting. */
const LEAVING_TIMEOUT_MS = 5000;

/** What a session without a connector answers when it is asked how it is. */
export const CONNECTOR_OFFLINE = "connector offline";

/** `last_error` of a session that nobody stopped. */
const UPSTREAM_ENDED = "the session's program or peer ended";

/** `last_error` of a session whose place another worker has. */
const REPLACED = "another worker took over this session";

/** How a connector is built for one session. The connector registry's shape. */
export type ConnectorBuilder = (
  sessionId: string,
  displayName: string,
  connectorType: string,
  config: Record<string, unknown>,
) => SessionConnector;

/** What a runtime is wired with. The real thing unless a test says otherwise. */
export interface SessionRuntimeOptions {
  /** How a connector is built. The connector registry by default. */
  build?: ConnectorBuilder | undefined;
  /** The clock, in seconds — the unit every instant on this wire is in. */
  now?: (() => number) | undefined;
  /**
   * Where sessions are recorded. The no-op store unless one is supplied:
   * bootstrap supplies the one the configuration names.
   */
  recordingStore?: RecordingStore | undefined;
  /** How sessions are recorded. The configuration defaults unless supplied. */
  recordingSettings?: RecordingSettings | undefined;
  /**
   * What annotates recordings. None unless supplied: bootstrap supplies the
   * reference's built-in rules, as its server factory does for every runtime.
   */
  detector?: PatternDetector | undefined;
  /** `security.block_private_connector_targets`. Off unless supplied. */
  blockPrivateConnectorTargets?: boolean | undefined;
  /** `pam.capture_socket_mode`. Its owner alone unless supplied. */
  captureSocketMode?: number | undefined;
  /** Where captured sessions are kept over a restart, if they are. */
  captureState?: CaptureStateStore | undefined;
  /** What makes the requests of a shell's commands. The shell itself unless supplied. */
  ushellSend?: Send | undefined;
  /** How long to wait before each further attempt. */
  backoffMs?: readonly number[] | undefined;
  /** Where failures are logged. The reference's own logger unless one is supplied. */
  logger?: Logger | undefined;
}

/** The connectors that dial a host a session names. */
const REMOTE_CONNECTOR_TYPES: ReadonlySet<string> = new Set(["ssh", "telnet", "websocket"]);

/** What the server says of every session, whatever the session asks for. */
export interface ConnectorRules {
  /** `security.block_private_connector_targets`. */
  blockPrivate: boolean;
  /** `pam.capture_socket_mode`: who may connect to a socket this server listens on. */
  captureSocketMode?: number | undefined;
  /** What makes the requests of a shell's commands, if not the shell itself. */
  ushellSend?: Send | undefined;
}

/**
 * The settings a connector is built from: the stored ones, the session's input
 * mode, and the server's own rules over both.
 *
 * Port of `HostedSessionRuntime._effective_connector_config`. A session may ask
 * to be kept off private addresses; it cannot lift the deployment's block.
 */
export function connectorSettings(definition: SessionDefinition, rules: ConnectorRules): Record<string, unknown> {
  const own = definition.connector_config;
  const settings = { ...own, input_mode: definition.input_mode };
  if (definition.connector_type === "ushell") {
    return { ...settings, send: rules.ushellSend };
  }
  if (definition.connector_type === "pty_capture") {
    return { ...settings, socket_mode: rules.captureSocketMode };
  }
  return REMOTE_CONNECTOR_TYPES.has(definition.connector_type)
    ? {
        ...settings,
        block_private_connector_targets: rules.blockPrivate || pyTruthy(own.block_private_connector_targets),
      }
    : settings;
}

/** Whether trying again could change it. */
function isFinal(error: unknown): boolean {
  return error instanceof ConnectorRefusedError || error instanceof EgressBlockedError;
}

/** Another worker has the session's place. */
class ReplacedError extends Error {}

/** A session from its start to its stop, however often it is connected meanwhile. */
interface Running {
  readonly abort: AbortController;
  /** Settles once its first attempt is decided. */
  readonly tried: Promise<void>;
  /** Settles once nothing of it is left. */
  over: Promise<void>;
  connector: SessionConnector | undefined;
  attached: AttachedWorker | undefined;
  /** What keeps its screen, while a connector of a kept session is up. */
  keeper: ScreenKeeper | undefined;
  /** The first thing that failed as it was stopped. */
  failure: { error: unknown } | undefined;
}

/**
 * The sessions this server runs.
 *
 * Separate from {@link SessionRegistry}, which holds what a session *is* and
 * what state it is in: this holds what is alive, and is the only thing that
 * moves a session between states.
 */
export class SessionRuntimes {
  readonly #registry: SessionRegistry;
  readonly #hub: SessionHub;
  readonly #build: ConnectorBuilder;
  readonly #now: () => number;
  readonly #running = new Map<string, Running>();
  /** Connectors that were still starting when their session was stopped. */
  readonly #leaving = new Set<Promise<void>>();
  /**
   * Each session's recording, open or not, until the session is deleted.
   *
   * Not cleared when a session stops: the reference's equivalent state lives
   * on its runtime object, which a stop and a start reuse, so the event
   * sequence, the annotation carry and the password-prompt flag continue.
   */
  readonly #recordings = new Map<string, SessionRecording>();
  readonly #recordingStore: RecordingStore;
  readonly #recordingSettings: RecordingSettings;
  readonly #detector: PatternDetector | undefined;
  readonly #rules: ConnectorRules;
  readonly #captureState: CaptureStateStore | undefined;
  readonly #backoffMs: readonly number[];
  readonly #logger: Logger;

  constructor(registry: SessionRegistry, hub: SessionHub, options: SessionRuntimeOptions = {}) {
    this.#registry = registry;
    hub.externalRecording = new ExternalRecording(hub, registry, (id) => this.#recordingFor(id));
    registry.externalConnected = (id) => hub.registry.get(id)?.workerWs !== undefined;
    this.#hub = hub;
    this.#build = options.build ?? buildConnector;
    this.#now = options.now ?? (() => Date.now() / 1000);
    this.#recordingStore = options.recordingStore ?? new NullRecordingStore();
    this.#recordingSettings =
      options.recordingSettings ?? recordingSettingsFrom(SERVER_CONFIG_DEFAULTS.recording as Record<string, unknown>);
    this.#detector = options.detector;
    const { blockPrivateConnectorTargets: blockPrivate = false, captureSocketMode, ushellSend } = options;
    this.#rules = { blockPrivate, captureSocketMode, ushellSend };
    this.#captureState = options.captureState;
    this.#backoffMs = options.backoffMs ?? RETRY_BACKOFF_MS;
    this.#logger = options.logger ?? getLogger("provide.uterm.server.runtime");
  }

  /** Where a local store writes, which a download must resolve inside. */
  get recordingDirectory(): string {
    return this.#recordingSettings.directory;
  }

  /** The store sessions are recorded to, for whatever reads recordings back. */
  get recordingStore(): RecordingStore {
    return this.#recordingStore;
  }

  /**
   * Write out what a session's recording has buffered.
   *
   * The reference's `flush_recording`: a reader that wants what was just
   * typed calls this first. A session that is not up, or does not record, has
   * nothing buffered.
   */
  async flushRecording(sessionId: string): Promise<void> {
    await this.#recordings.get(sessionId)?.flush();
  }

  /** Write an event into a session's recording, while it records. */
  async recordEvent(sessionId: string, event: string, data: Record<string, unknown>): Promise<void> {
    await this.#recordings.get(sessionId)?.logEvent(event, data);
  }

  /** A session's recording, made the first time the session is started. */
  #recordingFor(sessionId: string): SessionRecording {
    let recording = this.#recordings.get(sessionId);
    if (recording === undefined) {
      recording = new SessionRecording(sessionId, this.#recordingStore, this.#recordingSettings, {
        detector: this.#detector,
        instance: this.#captureState?.recordingInstance(sessionId),
        logger: this.#logger,
      });
      this.#recordings.set(sessionId, recording);
    }
    return recording;
  }

  /** The live connector for a session, or nothing when it is not up. */
  connector(sessionId: string): SessionConnector | undefined {
    return this.#running.get(sessionId)?.connector;
  }

  /**
   * Tell a running connector its input mode changed.
   *
   * A session that is not up is not an error: its connector is built in the
   * new mode when it next starts.
   */
  async setMode(sessionId: string, mode: InputMode): Promise<void> {
    // If the first start is in progress, it already read the previous mode.
    await this.#running.get(sessionId)?.tried;
    await this.#ask(sessionId, (connector) => connector.setMode(mode));
  }

  /** Clear a session's screen, if it has one. */
  async clear(sessionId: string): Promise<void> {
    await this.#ask(sessionId, (connector) => connector.clear());
  }

  /** What a session's connector says of itself. */
  async analyze(sessionId: string): Promise<string> {
    return (await this.connector(sessionId)?.getAnalysis()) ?? CONNECTOR_OFFLINE;
  }

  /** Ask a connector something, and show the hub what it answers. */
  async #ask(sessionId: string, question: (connector: SessionConnector) => Promise<WorkerMessage[]>): Promise<void> {
    const running = this.#running.get(sessionId);
    if (running?.connector !== undefined) {
      const answer = await question(running.connector);
      await running.attached?.deliver(answer);
    }
  }

  /**
   * Offer a session's new settings to its connector, which may take them as it
   * runs. If it does not, the status says that a restart is owed.
   *
   * @throws {Error} When it cannot use them, and then it has taken none.
   */
  reconfigure(definition: SessionDefinition): void {
    const connector = this.connector(definition.session_id);
    if (connector !== undefined) {
      const applied = connector.reconfigure?.(connectorSettings(definition, this.#rules)) ?? false;
      this.#registry.setState(definition.session_id, { config_pending_restart: !applied });
    } else if (this.#registry.status(definition.session_id)?.lifecycle_state === "starting") {
      // The connector is being built with the old settings and cannot take new ones yet.
      this.#registry.setState(definition.session_id, { config_pending_restart: true });
    }
  }

  /**
   * Start a session, and keep it up until it is stopped.
   *
   * Never fails: a session that cannot start says so in its own state. One
   * that runs, or is starting, is left alone, and one that is being stopped
   * starts once it has.
   *
   * @returns What settles once it is up, or its first attempt has failed.
   */
  start(sessionId: string): Promise<void> {
    if (this.#registry.definition(sessionId)?.connector_type === "external") return Promise.resolve();
    const before = this.#running.get(sessionId);
    if (before !== undefined) {
      return before.abort.signal.aborted ? before.over.then(() => this.start(sessionId)) : before.tried;
    }
    if (this.#registry.definition(sessionId) === undefined) {
      // Deleted under the caller, which is a race and not a fault.
      return Promise.resolve();
    }
    let decided!: () => void;
    const running: Running = {
      abort: new AbortController(),
      tried: new Promise((resolve) => {
        decided = resolve;
      }),
      over: Promise.resolve(),
      connector: undefined,
      attached: undefined,
      keeper: undefined,
      failure: undefined,
    };
    this.#running.set(sessionId, running);
    this.#registry.setState(sessionId, { lifecycle_state: "starting", stopped_at: null, last_error: null });
    running.over = this.#keepUp(sessionId, running, decided).finally(() => {
      if (this.#running.get(sessionId) === running) {
        this.#running.delete(sessionId);
      }
      decided();
    });
    return running.tried;
  }

  /** One connection after another, until it is stopped or there is no point. */
  async #keepUp(sessionId: string, running: Running, decided: () => void): Promise<void> {
    const { signal } = running.abort;
    for (let attempt = 0; !signal.aborted; attempt += 1) {
      this.#tell(sessionId, running, { lifecycle_state: "starting" });
      const { error, closing } = await this.#connect(sessionId, running, decided);
      if (signal.aborted || this.#isOver(sessionId, running, error)) {
        break;
      }
      const why = closing === undefined ? errorText(error) : `${errorText(error)}; ${errorText(closing)}`;
      this.#tell(sessionId, running, { lifecycle_state: "error", last_error: why });
      this.#logger.warn({ session_id: sessionId, error: diagnosticCode(error) }, "hosted_session_runtime_failed");
      if (isFinal(error)) {
        break;
      }
      decided();
      const waitMs = this.#backoffMs[Math.min(attempt, this.#backoffMs.length - 1)] as number;
      await delay(waitMs, undefined, { signal, ref: false }).catch(() => undefined);
      if (!signal.aborted && this.#isOver(sessionId, running)) {
        break;
      }
    }
    await this.#discardConnector(sessionId, running);
    const { failure } = running;
    this.#tell(sessionId, running, {
      lifecycle_state: "stopped",
      connected: false,
      stopped_at: this.#now(),
      ...(failure === undefined ? {} : { last_error: errorText(failure.error) }),
    });
  }

  /** Whether the session came to an end of its own, which is then said. */
  #isOver(sessionId: string, running: Running, error?: unknown): boolean {
    if (error instanceof ReplacedError) {
      this.#logger.warn({ session_id: sessionId }, "hosted_session_replaced");
      this.#tell(sessionId, running, { last_error: REPLACED });
      return true;
    }
    if (running.connector?.isConnected() === false) {
      this.#logger.info({ session_id: sessionId }, "hosted_session_upstream_ended");
      this.#tell(sessionId, running, { last_error: UPSTREAM_ENDED });
      return true;
    }
    return false;
  }

  /**
   * One connection of a session to the hub, from its beginning to its end.
   *
   * @returns What ended it, and what went wrong as it was taken down.
   */
  async #connect(
    sessionId: string,
    running: Running,
    decided: () => void,
  ): Promise<{ error: unknown; closing: unknown }> {
    const { signal } = running.abort;
    let recording: SessionRecording | undefined;
    let ended: unknown;
    /** What the attachment has survived meanwhile. */
    let lastError: string | null = null;
    const wentWrong = (error: string | null) => {
      lastError = error === null ? null : errorText(error);
      this.#tell(sessionId, running, { last_error: lastError });
    };
    try {
      // Read each time: a change made since the last attempt counts.
      const definition = this.#registry.definition(sessionId) as SessionDefinition;
      if (running.connector === undefined) {
        this.#tell(sessionId, running, { config_pending_restart: false });
        const [connector, keeper] = await this.#startConnector(definition, signal);
        running.connector = connector;
        running.keeper = keeper;
      }
      // Opened once the connector is up and before the worker attaches: a
      // recording spans one worker connection. Whether it records is read off
      // the session's own status, so the `recording_enabled` a client is shown
      // and what is written can never be two different answers.
      recording = this.#recordingFor(sessionId);
      await recording.start((this.#registry.status(sessionId) as SessionRuntimeStatus).recording_enabled);
      running.attached = await attachConnector(this.#hub, sessionId, running.connector, definition.input_mode, {
        now: this.#now,
        recording,
        keeper: running.keeper,
        signal,
        logger: this.#logger,
        // A failure the attachment survives is kept as `last_error`: the
        // session stays up, and a client can still see what went wrong.
        onError: wentWrong,
        onRecovered: () => wentWrong(null),
      });
      signal.throwIfAborted();
      this.#tell(sessionId, running, { lifecycle_state: "running", connected: true, last_error: lastError });
      decided();
      const why = await untilAborted(running.attached.dropped, signal);
      ended = why === "replaced" ? new ReplacedError() : new Error("the hub closed the worker's connection");
    } catch (error) {
      ended = error;
    }
    const closing = await this.#disconnect(sessionId, running, recording);
    return { error: ended, closing };
  }

  /**
   * Off the hub first, so nothing can take a lease on a worker on its way
   * down, and then the recording, which belongs to the connection.
   *
   * A step that fails does not keep the next from being taken: otherwise what
   * the connector holds outlives the session.
   *
   * @returns The first thing that failed.
   */
  async #disconnect(sessionId: string, running: Running, recording: SessionRecording | undefined): Promise<unknown> {
    const { attached } = running;
    running.attached = undefined;
    this.#tell(sessionId, running, { connected: false });
    let first: { error: unknown } | undefined;
    for (const step of [() => attached?.detach(), () => recording?.stop()]) {
      try {
        await step();
      } catch (error) {
        first ??= { error };
        this.#logger.warn(
          { session_id: sessionId, error: diagnosticCode(error) },
          "hosted_session_recording_close_failed",
        );
      }
    }
    if (running.abort.signal.aborted) {
      running.failure = first;
    }
    return first?.error;
  }

  /**
   * @throws {ConnectorRefusedError} When no connector can be made of what the
   *   session says.
   */
  async #startConnector(
    definition: SessionDefinition,
    signal: AbortSignal,
  ): Promise<[SessionConnector, ScreenKeeper | undefined]> {
    let connector: SessionConnector;
    try {
      connector = this.#build(
        definition.session_id,
        definition.display_name,
        definition.connector_type,
        connectorSettings(definition, this.#rules),
      );
    } catch (error) {
      throw new ConnectorRefusedError(errorText(error), { cause: error });
    }
    // Before it starts, so that nothing the program sends is drawn on an older screen.
    const keeper = keeperOf(this.#captureState, definition.session_id, connector, this.#logger);
    const starting = connector.start();
    try {
      await untilAborted(starting, signal);
    } catch (error) {
      if (signal.aborted) {
        // Nothing can call it back, so it is let go of as soon as it is there.
        const leaving = starting
          .then(() => connector.stop())
          .catch(() => undefined)
          .finally(() => this.#leaving.delete(leaving));
        this.#leaving.add(leaving);
      }
      throw error;
    }
    keeper?.started();
    return [connector, keeper];
  }

  /** Let go of a connector. One that fails to stop is let go of all the same. */
  async #discardConnector(sessionId: string, running: Running): Promise<void> {
    const { connector, keeper } = running;
    running.connector = undefined;
    running.keeper = undefined;
    // The next one is built from what is stored.
    this.#tell(sessionId, running, { config_pending_restart: false });
    // What a restart draws again, or what the session leaves.
    await keeper?.saveNow();
    await connector?.stop().catch(() => undefined);
  }

  /**
   * Stop a session, whatever it is doing.
   *
   * @throws What failed first on the way down, once it is down.
   */
  async stop(sessionId: string): Promise<void> {
    if (this.#registry.definition(sessionId)?.connector_type === "external") return;
    if (this.#registry.definition(sessionId) === undefined) await this.#hub.externalRecording?.end(sessionId);
    const running = this.#running.get(sessionId);
    if (running === undefined) {
      this.#registry.setState(sessionId, { lifecycle_state: "stopped", connected: false, stopped_at: this.#now() });
      return;
    }
    running.abort.abort();
    await running.over;
    if (running.failure !== undefined) {
      throw running.failure.error;
    }
  }

  /** Say whether the program that shares a session by a tunnel is there: such a session has no connector here. */
  setTunnelConnected(sessionId: string, connected: boolean): void {
    this.#registry.setState(
      sessionId,
      connected
        ? { lifecycle_state: "running", connected, last_error: null, stopped_at: null }
        : { lifecycle_state: "stopped", connected, stopped_at: this.#now() },
    );
  }

  /**
   * Forget a session that is deleted. Another with its id begins afresh, even
   * when this one has still not stopped.
   */
  forget(sessionId: string): void {
    this.#recordings.delete(sessionId);
    this.#running.delete(sessionId);
  }

  /** Say how a session is doing, as long as it is this one that has the id. */
  #tell(sessionId: string, running: Running, state: Partial<SessionRuntimeState>): void {
    if (this.#running.get(sessionId) === running) {
      this.#registry.setState(sessionId, state);
    }
  }

  /**
   * Bring up every session the configuration flagged `auto_start`.
   *
   * All at once: a host that does not answer holds up no other session. It is
   * done once each has had its first attempt.
   */
  async startAutoStart(): Promise<void> {
    const flagged = this.#registry.definitions().filter((definition) => definition.auto_start);
    await Promise.all(flagged.map((definition) => this.start(definition.session_id)));
  }

  /**
   * Bring every session back down.
   *
   * @throws What failed first, in the order the sessions were started, once
   *   all of them are down.
   */
  async stopAll(): Promise<void> {
    const outcomes = await Promise.allSettled([...this.#running.keys()].map((sessionId) => this.stop(sessionId)));
    await within(Promise.all(this.#leaving), LEAVING_TIMEOUT_MS);
    await this.#hub.externalRecording?.closeAll();
    await this.#recordingStore.close?.();
    for (const outcome of outcomes) {
      if (outcome.status === "rejected") {
        throw outcome.reason;
      }
    }
  }
}
