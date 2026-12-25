//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Bringing configured sessions up, and reporting honestly while it happens.
 *
 * Port of the part of `provide.uterm.server.registry.SessionRegistry` that
 * *runs* things — `start_session`, `start_auto_start_sessions`, `shutdown` —
 * together with the lifecycle half of
 * `provide.uterm.server.runtime.HostedSessionRuntime` that those reach.
 *
 * ## What this is, and what it is not
 *
 * The reference's runtime is a worker: it owns a connector *and* attaches to
 * the hub, and it reports `running` and `connected` once both are up. This one
 * does both too — `worker-attach.ts` joins the connector to the hub — so the
 * two fields carry the same two meanings here that they do there.
 *
 * `running` claims the session has been brought up: its connector was built
 * from the definition, `start()` was called on it and returned, and the
 * connector is live and will answer for itself. For the reference `shell`
 * connector — the one the default configuration uses, and the only one this
 * port registers — that is the entire session, because it has no network
 * underneath it.
 *
 * `connected` claims the worker is attached to the hub: the hub holds its
 * socket, will pause it for a lease, and can ask it for a screen. That is what
 * the field means in the reference, and it is a genuinely separate question
 * from the lifecycle one — which is why it is a separate field. Encoding it
 * into `lifecycle_state` would collapse two questions into one and lose both
 * answers; online and offline are not lifecycle states.
 *
 * The one thing neither claims is that a *browser* can reach the session. This
 * server binds no WebSocket, so nothing renders it live. That shows up as an
 * empty presence set, not as a lifecycle or a connection.
 *
 * ## Where a failed start comes to rest, and why it is not `error`
 *
 * A start that fails is recorded as `stopped`, with the message in
 * `last_error` and the instant in `stopped_at`. That is the reference's own
 * resting place, recorded in `sessionruntime_golden.json`.
 *
 * `error` looks like the obvious name and is the wrong one. In
 * `HostedSessionRuntime._run` (runtime.py, ~425-482) `_state = "error"` is
 * assigned *inside* the retry loop, so it is only ever observable between
 * attempts: a failure classified permanent breaks out of the loop and the line
 * after it assigns `stopped` and `_stopped_at`, while a transient one sleeps a
 * backoff and comes round to `starting` again. Nothing ever rests at `error`.
 *
 * So the field that separates "stopped because nobody asked it to run" from
 * "stopped because it tried and failed" is `last_error`, not the state — which
 * is exactly why both are written here. Reporting `error` instead would have
 * meant clients switching on `lifecycle_state` see a value the reference never
 * leaves them looking at.
 *
 * `error` stays in the vocabulary because it is in the reference's, and a
 * client must be able to name what it may be sent. This runtime has no retry
 * loop, so it never assigns it.
 */

import type { PatternDetector } from "../annotation/index.ts";
import { buildConnector, pyTruthy, type SessionConnector } from "../connectors/index.ts";
import type { InputMode } from "../hub/index.ts";
import { NullRecordingStore, type RecordingStore } from "../recording/index.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import type { SessionHub } from "./session-hub.ts";
import { type RecordingSettings, recordingSettingsFrom, SessionRecording } from "./session-recording.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { SessionDefinition, SessionRuntimeStatus } from "./session-status.ts";
import { type AttachedWorker, attachConnector } from "./worker-attach.ts";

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
}

/** The connectors that dial a host a session names. */
const REMOTE_CONNECTOR_TYPES: ReadonlySet<string> = new Set(["ssh", "telnet", "websocket"]);

/**
 * The settings a connector is built from: the stored ones, the session's input
 * mode, and the server's own rule over both.
 *
 * Port of `HostedSessionRuntime._effective_connector_config`. A session may ask
 * to be kept off private addresses; it cannot lift the deployment's block.
 */
export function connectorSettings(definition: SessionDefinition, blockPrivate: boolean): Record<string, unknown> {
  const own = definition.connector_config;
  const settings = { ...own, input_mode: definition.input_mode };
  return REMOTE_CONNECTOR_TYPES.has(definition.connector_type)
    ? {
        ...settings,
        block_private_connector_targets: blockPrivate || pyTruthy(own.block_private_connector_targets),
      }
    : settings;
}

/** What went wrong, as `last_error` carries it. */
function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The sessions this server has actually brought up.
 *
 * Separate from {@link SessionRegistry}, which holds what a session *is* and
 * what state it is in: this holds the live connectors and is the only thing
 * that moves a session between states. The registry's `setState` is the seam
 * between them, so the read surface never has to know a runtime exists.
 */
export class SessionRuntimes {
  readonly #registry: SessionRegistry;
  readonly #hub: SessionHub;
  readonly #build: ConnectorBuilder;
  readonly #now: () => number;
  /** Only sessions that are all the way up: one still starting is not in here. */
  readonly #connectors = new Map<string, SessionConnector>();
  /** The hub attachment for each running session, for taking it back off. */
  readonly #attached = new Map<string, AttachedWorker>();
  /** Each start under way, to join a second start to and to stop on shutdown. */
  readonly #starting = new Map<string, { promise: Promise<void>; abort: AbortController }>();
  /**
   * Each session's recording, open or not, kept for as long as this object.
   *
   * Not cleared when a session stops: the reference's equivalent state lives
   * on its runtime object, which a stop and a start reuse, so the event
   * sequence, the annotation carry and the password-prompt flag continue.
   */
  readonly #recordings = new Map<string, SessionRecording>();
  readonly #recordingStore: RecordingStore;
  readonly #recordingSettings: RecordingSettings;
  readonly #detector: PatternDetector | undefined;
  readonly #blockPrivate: boolean;

  constructor(registry: SessionRegistry, hub: SessionHub, options: SessionRuntimeOptions = {}) {
    this.#registry = registry;
    this.#hub = hub;
    this.#build = options.build ?? buildConnector;
    this.#now = options.now ?? (() => Date.now() / 1000);
    this.#recordingStore = options.recordingStore ?? new NullRecordingStore();
    this.#recordingSettings =
      options.recordingSettings ?? recordingSettingsFrom(SERVER_CONFIG_DEFAULTS.recording as Record<string, unknown>);
    this.#detector = options.detector;
    this.#blockPrivate = options.blockPrivateConnectorTargets ?? false;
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

  /** A session's recording, made the first time the session is started. */
  #recordingFor(sessionId: string): SessionRecording {
    let recording = this.#recordings.get(sessionId);
    if (recording === undefined) {
      recording = new SessionRecording(sessionId, this.#recordingStore, this.#recordingSettings, {
        detector: this.#detector,
      });
      this.#recordings.set(sessionId, recording);
    }
    return recording;
  }

  /** The live connector for a session, or nothing when it is not up. */
  connector(sessionId: string): SessionConnector | undefined {
    return this.#connectors.get(sessionId);
  }

  /**
   * Tell a running connector its input mode changed.
   *
   * A session that is not up is not an error: the definition and the hub have
   * already recorded the new mode, and the connector will be built in it when
   * the session next starts. The reference reaches its connector through the
   * runtime for the same reason — the mode is a property of the session, and
   * the connector is only one of the places holding a copy.
   */
  async setMode(sessionId: string, mode: InputMode): Promise<void> {
    await this.#connectors.get(sessionId)?.setMode(mode);
  }

  /**
   * Bring one session up.
   *
   * Never throws: a session that cannot start says so in its own state, which
   * is the only way a caller starting several of them can carry on past one.
   *
   * A start already under way for the session is joined, not repeated: the
   * second caller gets the first one's promise. The reference's `start()`
   * returns early on a task that is still running for the same reason — two
   * connectors for one session would be one too many, and the second would
   * leak.
   */
  start(sessionId: string): Promise<void> {
    const inFlight = this.#starting.get(sessionId);
    if (inFlight !== undefined) {
      return inFlight.promise;
    }
    const definition = this.#registry.definition(sessionId);
    // A start for a session that was deleted under the caller is a race, not a
    // fault — the same tolerance `setState` has for the same reason. And one
    // that is already up is left alone: a second start must not rebuild the
    // connector or rewind the state.
    if (definition === undefined || this.#connectors.has(sessionId)) {
      return Promise.resolve();
    }
    const abort = new AbortController();
    const promise = this.#bringUp(sessionId, definition, abort.signal).finally(() => {
      this.#starting.delete(sessionId);
    });
    this.#starting.set(sessionId, { promise, abort });
    return promise;
  }

  /** {@link start}, once it is known nothing else is starting the session. */
  async #bringUp(sessionId: string, definition: SessionDefinition, signal: AbortSignal): Promise<void> {
    // `starting`, and last time's outcome cleared with it — what failed before
    // is not what is happening now. The reference's `start()` sets all three.
    this.#registry.setState(sessionId, {
      lifecycle_state: "starting",
      stopped_at: null,
      last_error: null,
    });

    /** Set once the connector has started: only a started one is stopped. */
    let connector: SessionConnector | undefined;
    let recording: SessionRecording | undefined;
    let attached: AttachedWorker | undefined;
    try {
      const built = this.#build(
        sessionId,
        definition.display_name,
        definition.connector_type,
        // A copy: a connector that normalised its settings in place would
        // otherwise rewrite the definition every request is answered from.
        connectorSettings(definition, this.#blockPrivate),
      );
      await built.start();
      connector = built;
      // A shutdown that arrived while the connector was starting: what was
      // brought up so far is taken down again below, rather than marked
      // running behind the shutdown's back.
      signal.throwIfAborted();
      // Opened once the connector is up and before the worker attaches, which
      // is where the reference opens it: a recording spans one worker
      // connection. Whether it records is read off the session's own status,
      // so the `recording_enabled` a client is shown and what is actually
      // written can never be two different answers.
      recording = this.#recordingFor(sessionId);
      await recording.start((this.#registry.status(sessionId) as SessionRuntimeStatus).recording_enabled);
      // Attached to the hub as a worker, which is what makes the session
      // leasable: the hub arbitrates over workers, and one that had merely
      // been started would be refused every acquire with `no_worker`. An
      // attachment that fails, or is stopped — including by a shutdown that
      // arrived while the recording was opening, which it sees on entry —
      // takes its own worker back off the hub.
      attached = await attachConnector(this.#hub, sessionId, connector, definition.input_mode, {
        now: this.#now,
        recording,
        signal,
        // A failure the attachment survives is kept as `last_error`, as the
        // reference's run loop keeps it in `_last_error`: the session stays
        // up, and a client can still see what went wrong.
        onError: (error) => this.#registry.setState(sessionId, { last_error: error }),
      });
      signal.throwIfAborted();
      // Held only once it is all the way up, so a shutdown never finds half a
      // session: anything still starting is the start's own to take down.
      this.#connectors.set(sessionId, connector);
      this.#attached.set(sessionId, attached);
      this.#registry.setState(sessionId, { lifecycle_state: "running", connected: true });
    } catch (error) {
      // Taken down in the order a stop takes it down: off the hub, then the
      // recording — which belongs to the connection that just failed, as the
      // reference's `finally` closes it — then the connector, as its
      // `_stop_connector` discards it when its run loop gives up. Each step's
      // own failure is suppressed: the session is going down either way, and
      // a store that cannot close must not turn a reported failure into a
      // thrown one.
      await attached?.detach().catch(() => undefined);
      await recording?.stop().catch(() => undefined);
      await connector?.stop().catch(() => undefined);
      // `stopped`, with the instant — where the reference's run loop comes to
      // rest when it gives up, or is stopped. A start that failed says why; one
      // a shutdown stopped did not fail, and says nothing. See the note on
      // `error` above.
      this.#registry.setState(sessionId, {
        lifecycle_state: "stopped",
        connected: false,
        stopped_at: this.#now(),
        ...(signal.aborted ? {} : { last_error: errorText(error) }),
      });
    }
  }

  /**
   * Bring up every session the configuration flagged `auto_start`.
   *
   * `registry.start_auto_start_sessions()`, which the reference runs from its
   * application lifespan. A port that stored the flag and never acted on it
   * would report "not running" to every client for a session the operator
   * asked to have running — while echoing `auto_start: true` back at them in
   * the same object.
   *
   * In configuration order, and one that will not come up does not cost the
   * rest their boot.
   */
  async startAutoStart(): Promise<void> {
    for (const definition of this.#registry.definitions()) {
      if (definition.auto_start) {
        await this.start(definition.session_id);
      }
    }
  }

  /**
   * Bring every session back down. The reference's `registry.shutdown()`.
   *
   * Something that starts connectors has to be able to release them, or a
   * server that stopped listening would still be holding whatever they hold.
   */
  async stopAll(): Promise<void> {
    // Starts still under way are told to stop and waited for: each takes down
    // whatever it had brought up, so none can finish behind the shutdown and
    // mark its session running. A connector still in its own `start()` is
    // waited out — nothing can cancel it — and stopped as soon as it returns.
    const starting = [...this.#starting.values()];
    for (const { abort } of starting) {
      abort.abort();
    }
    await Promise.all(starting.map(({ promise }) => promise));
    /** The first thing that failed on the way down, thrown once all are down. */
    let failure: { error: unknown } | undefined;
    for (const [sessionId, connector] of this.#connectors) {
      let lastError: string | undefined;
      /** Keep the first failure of this session's stop, and carry on. */
      const fail = (error: unknown) => {
        lastError ??= errorText(error);
        failure ??= { error };
      };
      // Detached before it is stopped, so nothing can take a lease on a
      // worker whose connector is on its way down. Present: a session is held
      // only once it is attached.
      await (this.#attached.get(sessionId) as AttachedWorker).detach().catch(fail);
      // Closed before the connector, as the reference closes the recording
      // with the worker connection and only then stops the connector. Its own
      // step, so a detach that failed still gets the final flush and the
      // closing entry written. Present: a session's recording is made before
      // its connector is held.
      //
      // A final flush that failed (disk full, EACCES) still has to let the
      // connector go: otherwise the PTY or ssh process it holds outlives the
      // server, and the session reads "running, connected" with nothing behind
      // it. The reference's `stop()` raises the same error out of
      // `_stop_recording` — before it reaches `_discard_connector` or the state
      // update, which is the leak. Here the error is kept as `last_error`, the
      // rest of the stop goes ahead, and it is raised once every session is
      // down.
      await (this.#recordings.get(sessionId) as SessionRecording).stop().catch(fail);
      // The reference's `_discard_connector`, which suppresses a connector
      // that fails to stop: the session is going down either way.
      await connector.stop().catch(() => undefined);
      this.#registry.setState(sessionId, {
        lifecycle_state: "stopped",
        connected: false,
        stopped_at: this.#now(),
        ...(lastError === undefined ? {} : { last_error: lastError }),
      });
    }
    this.#attached.clear();
    this.#connectors.clear();
    if (failure !== undefined) {
      throw failure.error;
    }
  }
}
