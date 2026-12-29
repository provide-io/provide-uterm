//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The events a hub keeps per worker, and whoever watches them come in.
 *
 * Port of `append_event` and `commit_snapshot_event` of the Python module
 * `provide.uterm.server.bridge.hub.router_impl`, and of the delivery half of
 * `event_bus`. What the terminal showed is redacted before it is stored, so
 * that no reader of the ring, now or later, is one more way out for a secret.
 */

import {
  extractPromptId,
  redactFrameFields,
  type WorkerRegistry,
  type WorkerSocket,
  type WorkerTermState,
} from "../hub/index.ts";
import { defaultRedactionRules, redactStructure, StreamRedactor } from "../redaction/index.ts";

/** What is taken out of an event before it is kept. */
const STORED_EVENT_RULES = defaultRedactionRules();
const STORED_EVENT_REDACTOR = new StreamRedactor(STORED_EVENT_RULES);

/** How much of one piece of output an event keeps, in characters. */
export const MAX_EVENT_DATA_CHARS = 8192;

/** How much of what was typed an event keeps, in characters. */
export const MAX_EVENT_KEYS_CHARS = 120;

/** An event as it is stored. */
export interface StoredEvent extends Record<string, unknown> {
  seq: number;
  ts: number;
  type: string;
  data: Record<string, unknown>;
}

/** The first `max` characters of `text`, never half of one. */
function cut(text: string, max: number): string {
  return text.length <= max ? text : Array.from(text).slice(0, max).join("");
}

/** `text` as somebody may read it who is not to know the secrets in it. */
export function withoutSecrets(text: string): string {
  return STORED_EVENT_REDACTOR.redact(text);
}

/**
 * What was typed, as an event keeps it.
 *
 * Redacted whole and then cut: the other way round, the cut can leave the
 * first half of a password that no rule knows any more.
 */
export function typedKeys(text: string): string {
  return cut(withoutSecrets(text), MAX_EVENT_KEYS_CHARS);
}

/** `data` without the secrets in what the terminal showed, for an event of `type`. */
function redactedData(type: string, data: Record<string, unknown>, maxChars: number): Record<string, unknown> {
  switch (type) {
    case "term":
      return typeof data.data === "string" ? { ...data, data: cut(withoutSecrets(data.data), maxChars) } : data;
    case "analysis": {
      const { type: _tag, ...redacted } = redactFrameFields({ ...data, type }, STORED_EVENT_RULES);
      return redacted;
    }
    case "annotation":
      return redactStructure(data, STORED_EVENT_REDACTOR.redact, { keyAware: true }) as Record<string, unknown>;
    default:
      return data;
  }
}

/** Told of each event of one worker as it is stored. */
export interface EventWatcher {
  onEvent(event: StoredEvent): void;
  /** Told once that the worker was taken away. Whoever leaves this out stays for the next one. */
  onClosed?: (() => void) | undefined;
}

/** The event rings of a hub's workers. */
export class EventLog {
  readonly #registry: WorkerRegistry<WorkerTermState>;
  readonly #wallNow: () => number;
  readonly #watchers = new Map<string, Set<EventWatcher>>();
  readonly #maxDataChars: number;

  constructor(
    registry: WorkerRegistry<WorkerTermState>,
    wallNow: () => number,
    maxDataChars: number = MAX_EVENT_DATA_CHARS,
  ) {
    this.#registry = registry;
    this.#maxDataChars = maxDataChars;
    this.#wallNow = wallNow;
  }

  /**
   * Append one event to a worker's log, and return it.
   *
   * A worker that has gone still gets an event *object* back, with sequence
   * zero and nothing stored: the caller is usually tidying up, and raising here
   * would turn a disconnect into an error. A screen comes in through
   * {@link commitSnapshot} and nowhere else.
   */
  append(workerId: string, type: string, data: Record<string, unknown> = {}): StoredEvent {
    const kept = redactedData(type, structuredClone(data), this.#maxDataChars);
    const state = this.#registry.get(workerId);
    if (state === undefined) {
      return { seq: 0, ts: this.#wallNow(), type, data: kept };
    }
    state.eventSeq += 1;
    return this.#store(workerId, state, { seq: state.eventSeq, ts: this.#wallNow(), type, data: kept });
  }

  /**
   * Store one snapshot and its public ring event under the same sequence.
   *
   * There is no await between allocating the sequence and publishing the
   * paired copies. The event holds the whole snapshot and the id of its prompt,
   * redacted; the stored and returned frames stay as the worker sent them. Each
   * owns its value, so a caller cannot change the current state through its
   * input or the returned frame.
   *
   * @returns Nothing when `expectedWorker` is not the worker any more.
   */
  commitSnapshot(
    workerId: string,
    snapshot: Record<string, unknown>,
    expectedWorker?: WorkerSocket,
  ): Record<string, unknown> | undefined {
    const raw = structuredClone(snapshot);
    const state = this.#registry.get(workerId);
    if (expectedWorker !== undefined && state?.workerWs !== expectedWorker) {
      return undefined;
    }
    if (state === undefined) {
      return { ...raw, event_seq: 0 };
    }
    state.eventSeq += 1;
    const committed = { ...raw, event_seq: state.eventSeq };
    state.lastSnapshot = structuredClone(committed);
    this.#store(workerId, state, {
      seq: state.eventSeq,
      ts: this.#wallNow(),
      type: "snapshot",
      data: {
        ...redactFrameFields({ ...raw, type: "snapshot" }, STORED_EVENT_RULES),
        prompt_id: extractPromptId(raw) ?? null,
        event_seq: state.eventSeq,
      },
    });
    return committed;
  }

  /** Have `watcher` told of a worker's events from now on. Call what is returned to stop. */
  watch(workerId: string, watcher: EventWatcher): () => void {
    this.#watchers.set(workerId, (this.#watchers.get(workerId) ?? new Set()).add(watcher));
    return () => {
      const watchers = this.#watchers.get(workerId);
      watchers?.delete(watcher);
      if (watchers?.size === 0) {
        this.#watchers.delete(workerId);
      }
    };
  }

  /** How many watch a worker. */
  watcherCount(workerId: string): number {
    return this.#watchers.get(workerId)?.size ?? 0;
  }

  /** A worker was taken away: whoever watches no other is told, and waits no longer. */
  closeWorker(workerId: string): void {
    const watchers = [...(this.#watchers.get(workerId) ?? [])];
    const staying = watchers.filter(({ onClosed }) => onClosed === undefined);
    this.#watchers.delete(workerId);
    if (staying.length > 0) {
      this.#watchers.set(workerId, new Set(staying));
    }
    for (const watcher of watchers) {
      watcher.onClosed?.();
    }
  }

  #store(workerId: string, state: WorkerTermState, event: StoredEvent): StoredEvent {
    state.events.push(event);
    // Re-read rather than counted: the log drops its front when it overflows,
    // and a counter would not know that happened.
    state.minEventSeq = Number((state.events.at(0) as Record<string, unknown>).seq);
    for (const watcher of [...(this.#watchers.get(workerId) ?? [])]) {
      watcher.onEvent(event);
    }
    return event;
  }
}
