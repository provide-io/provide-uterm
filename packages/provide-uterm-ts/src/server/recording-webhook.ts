//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Recordings that a service of the operator's keeps, and this server does not. */

import { parseJson } from "../control-channel/index.ts";
import { displayUrl, type OutboundWay, sendChecked } from "../egress/index.ts";
import type { OutboundAnswer } from "../egress/send.ts";
import {
  type GetEntriesOptions,
  normalizeLimit,
  type RecordingEvent,
  type RecordingMeta,
  type RecordingStore,
} from "../recording/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import { within } from "./connect/byte-reader.ts";

/** How many writes may wait for the service, and how many characters they may have in all. */
export const MAX_WAITING_WRITES = 1024;
export const MAX_WAITING_BYTES = 16 * 1024 * 1024;

/** The longest a request may take, whatever is configured. */
const MAX_TIMEOUT_S = 60;

/** How long the last writes have when the server ends. */
const LAST_WRITES_MS = 10_000;

/** Counts the writes that the service did not take. */
const LOST_METRIC = "recording_webhook_writes_lost_total";

/** Where the service is, and what is told of it. */
export interface RecordingWebhookOptions extends OutboundWay {
  url: string;
  /** A bearer token. */
  secret: string | null;
  timeoutS: number;
  logger: Logger;
  onMetric: (name: string, value: number) => void;
}

/**
 * Hands every write to the service, one after the other, and asks it what there is.
 *
 * No session waits for the service. What it does not take is lost, which is
 * logged and counted, and a recording it does not answer for is an empty one.
 */
export class WebhookRecordingStore implements RecordingStore {
  readonly #options: RecordingWebhookOptions;
  readonly #way: OutboundWay & { headers: Record<string, string>; timeoutS: number };
  readonly #over = new AbortController();
  #waiting = 0;
  #size = 0;
  /** Settles with the last write that waits. */
  #written: Promise<void> = Promise.resolve();

  constructor(options: RecordingWebhookOptions) {
    const { url: _url, secret, timeoutS, logger: _logger, onMetric: _onMetric, ...way } = options;
    this.#options = options;
    this.#way = {
      ...way,
      timeoutS: Math.min(timeoutS, MAX_TIMEOUT_S),
      headers: secret ? { Authorization: `Bearer ${secret}` } : {},
      signal: this.#over.signal,
    };
  }

  async startSession(sessionId: string, metadata: Record<string, unknown>): Promise<void> {
    this.#write(sessionId, "start", { metadata });
  }

  async appendEvents(sessionId: string, events: readonly RecordingEvent[]): Promise<void> {
    this.#write(sessionId, "append", { events });
  }

  async endSession(sessionId: string): Promise<void> {
    this.#write(sessionId, "end");
  }

  async retireSession(sessionId: string): Promise<void> {
    this.#write(sessionId, "retire");
  }

  async recordingMeta(sessionId: string): Promise<RecordingMeta> {
    const { exists, size_bytes: size } = await this.#read(sessionId, "meta");
    const isSize = typeof size === "number" && Number.isSafeInteger(size) && size >= 0;
    return { session_id: sessionId, exists: exists === true, size_bytes: isSize ? size : 0 };
  }

  async getEntries(sessionId: string, query: GetEntriesOptions = {}): Promise<RecordingEvent[]> {
    const limit = normalizeLimit(query.limit ?? 0);
    const { offset, event } = query;
    const asked = new URLSearchParams({ limit: String(limit) });
    if (offset !== null && offset !== undefined) {
      asked.set("offset", String(offset));
    }
    if (event) {
      asked.set("event", event);
    }
    const { entries } = await this.#read(sessionId, `entries?${asked}`);
    return Array.isArray(entries) ? entries.filter(isObject).slice(0, limit) : [];
  }

  async getPath(): Promise<null> {
    return null;
  }

  /** Give what waits some time to be taken. Nothing is sent after that. */
  async close(): Promise<void> {
    await within(this.#written, LAST_WRITES_MS);
    this.#over.abort(new Error("given up"));
    await this.#written;
  }

  #write(sessionId: string, action: string, more: Record<string, unknown> = {}): void {
    const { logger, onMetric, url } = this.#options;
    const body = JSON.stringify({ session_id: sessionId, action, ...more });
    const what = { session_id: sessionId, action };
    if (this.#waiting === MAX_WAITING_WRITES || this.#size + body.length > MAX_WAITING_BYTES) {
      logger.warn(what, "recording_webhook_write_dropped");
      onMetric(LOST_METRIC, 1);
      return;
    }
    this.#waiting += 1;
    this.#size += body.length;
    this.#written = this.#written.then(async () => {
      try {
        const { status } = await sendChecked({
          ...this.#way,
          url,
          method: "POST",
          body,
          headers: { "Content-Type": "application/json", ...this.#way.headers },
          statusOnly: true,
        });
        if (status < 200 || status >= 300) {
          // Not what it says about it, which may quote the recording.
          throw new RecordingStatusError(status);
        }
      } catch (error) {
        const said = { ...what, url: displayUrl(url), error: recordingError(error) };
        logger.warn(said, "recording_webhook_write_failed");
        onMetric(LOST_METRIC, 1);
      }
      this.#waiting -= 1;
      this.#size -= body.length;
    });
  }

  /** The object the service answers with, or one that holds nothing. */
  async #read(sessionId: string, what: string): Promise<Record<string, unknown>> {
    const { logger, url } = this.#options;
    // What was recorded until now is part of what is asked for.
    await within(this.#written, this.#way.timeoutS * 1000);
    const asked = `${url}/${encodeURIComponent(sessionId)}/${what}`;
    try {
      return answered(await sendChecked({ ...this.#way, url: asked, method: "GET" }));
    } catch (error) {
      const said = { session_id: sessionId, url: displayUrl(url), error: recordingError(error) };
      logger.warn(said, "recording_webhook_read_failed");
      return {};
    }
  }
}

/** Only an HTTP status from the response can appear in the error label. */
class RecordingStatusError extends Error {
  readonly status: number;
  constructor(status: number) {
    super();
    this.status = status;
  }
}

function recordingError(error: unknown): string {
  return error instanceof RecordingStatusError ? `HTTP ${error.status}` : diagnosticCode(error);
}

function answered({ status, body }: OutboundAnswer): Record<string, unknown> {
  if (status !== 200) {
    throw new RecordingStatusError(status);
  }
  const answer = parseJson(new TextDecoder("utf-8", { fatal: true }).decode(body));
  return isObject(answer) ? answer : {};
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
