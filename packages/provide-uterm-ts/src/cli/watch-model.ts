//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What `uterm-ts watch` knows: the exchanges it has seen, and which of them is looked at. */

import { ControlFrameDecoder } from "../control-channel/index.ts";
import { detailLines } from "./watch-view.ts";

/** Exchanges that are kept, and their bytes. The oldest go first; the reference keeps them all. */
export const MAX_EXCHANGES = 5000;
export const MAX_KEPT_BYTES = 64 * 1024 * 1024;

/** The methods the filter steps through. The first is none. */
const METHODS = ["", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

/**
 * Where the details of a request are. The first two show them with the
 * requests, and look the same, as in the reference; the last on their own.
 */
export const LAYOUTS = ["horizontal", "vertical", "modal"] as const;
export type Layout = (typeof LAYOUTS)[number];

/** What a key asks for. */
export type Key = "quit" | "layout" | "filter" | "up" | "down" | "enter" | "escape";

/** The headers and the body of a request or of an answer. */
export interface Content {
  headers: [string, string][];
  /** The body in base64, when it was sent along. */
  body: string;
  size: number;
  truncated: boolean;
  binary: boolean;
}

export interface Answer extends Content {
  status: number;
  text: string;
  durationMs: number;
}

/** A request and, once there is one, its answer. */
export interface Exchange {
  id: string;
  method: string;
  url: string;
  request: Content;
  answer: Answer | undefined;
}

type Frame = Readonly<Record<string, unknown>>;

function textOf(value: unknown): string {
  return typeof value === "string" || typeof value === "number" ? String(value) : "";
}

function numberOf(value: unknown): number {
  return typeof value === "number" ? value : 0;
}

function contentOf({ headers, body_b64: body, body_size: size, body_truncated, body_binary }: Frame): Content {
  const named = typeof headers === "object" && headers !== null ? Object.entries(headers) : [];
  return {
    headers: named.map(([name, value]) => [name, textOf(value)]),
    body: textOf(body),
    size: Math.trunc(numberOf(size)),
    truncated: body_truncated === true,
    binary: body_binary === true,
  };
}

/** About how much memory something made of `texts` takes. */
function bytesOf(exchange: Exchange): number {
  const { id, method, url, request, answer } = exchange;
  const contents = [request, ...(answer === undefined ? [] : [answer])];
  const texts = [id, method, url, answer?.text ?? "", ...contents.flatMap((c) => [c.body, ...c.headers.flat()])];
  return texts.reduce((sum, text) => sum + text.length, 0);
}

/** Reads what is said about HTTP out of the messages for a viewer, where it is among terminal output. */
export class HttpFrames {
  readonly #decoder = new ControlFrameDecoder();

  read(message: string): Frame[] {
    try {
      return this.#decoder
        .feed(message)
        .flatMap((chunk) => (chunk.kind === "control" && chunk.control._channel === "http" ? [chunk.control] : []));
    } catch {
      // Nothing of a message that makes no sense is taken. The next may.
      return [];
    }
  }
}

/** The state of the view. */
export class WatchModel {
  readonly tunnelId: string;
  /** Requests seen, with those that are no longer kept. */
  requests = 0;
  /** The place of the exchange that is looked at, among those the filter leaves. */
  cursor = 0;
  /** The first line that is shown of its details, when they are on their own. */
  scroll = 0;
  filter = "";
  layout: Layout;
  /** Whether the tunnel can be seen, and if not why, when that is known. */
  connected = false;
  trouble = "";
  /** Whether the details are open in the modal layout. */
  open = false;
  columns = 80;
  rows = 24;
  over = false;
  readonly #exchanges: Exchange[] = [];
  #kept = 0;
  #details: { exchange: Exchange; answer: Answer | undefined; lines: string[] } | undefined;

  constructor(tunnelId: string, layout: Layout) {
    this.tunnelId = tunnelId;
    this.layout = layout;
  }

  /** Those that the filter leaves. */
  shown(): Exchange[] {
    return this.#exchanges.filter((exchange) => this.#passes(exchange));
  }

  /** The one that is looked at. */
  selected(): Exchange | undefined {
    return this.shown()[this.cursor];
  }

  /** It in full, as lines. A body is not decoded again for every key. */
  details(): string[] | undefined {
    const exchange = this.selected();
    if (exchange === undefined) {
      return undefined;
    }
    if (this.#details?.exchange !== exchange || this.#details.answer !== exchange.answer) {
      this.#details = { exchange, answer: exchange.answer, lines: detailLines(exchange) };
    }
    return this.#details.lines;
  }

  /** The details, when they have the screen to themselves. */
  alone(): string[] | undefined {
    return this.layout === "modal" && this.open ? this.details() : undefined;
  }

  key(key: Key): void {
    const alone = this.alone();
    switch (key) {
      case "quit":
        this.over = true;
        break;
      case "layout":
        this.layout = LAYOUTS[(LAYOUTS.indexOf(this.layout) + 1) % LAYOUTS.length] as Layout;
        break;
      case "filter":
        this.filter = METHODS[(METHODS.indexOf(this.filter) + 1) % METHODS.length] as string;
        if (this.cursor >= this.shown().length) {
          this.cursor = 0;
        }
        break;
      case "enter":
        this.open = this.layout === "modal";
        this.scroll = 0;
        break;
      case "escape":
        this.open = false;
        break;
      default: {
        const step = key === "up" ? -1 : 1;
        if (alone !== undefined) {
          this.scroll = Math.max(0, Math.min(this.scroll + step, alone.length - 1));
        } else {
          this.cursor = Math.max(0, Math.min(this.cursor + step, this.shown().length - 1));
        }
      }
    }
  }

  /** Take in one message. One that is neither a request nor the answer to one that is kept changes nothing. */
  frame(frame: Frame): void {
    const id = textOf(frame.id);
    if (frame.type === "http_req") {
      const exchange: Exchange = {
        id,
        method: textOf(frame.method),
        url: textOf(frame.url),
        request: contentOf(frame),
        answer: undefined,
      };
      this.requests += 1;
      this.#kept += bytesOf(exchange);
      this.#exchanges.push(exchange);
    } else if (frame.type === "http_res") {
      const exchange = this.#exchanges.findLast((one) => one.id === id);
      if (exchange === undefined) {
        return;
      }
      this.#kept -= bytesOf(exchange);
      exchange.answer = {
        ...contentOf(frame),
        status: Math.trunc(numberOf(frame.status)),
        text: textOf(frame.status_text),
        durationMs: numberOf(frame.duration_ms),
      };
      this.#kept += bytesOf(exchange);
    }
    while (this.#exchanges.length > MAX_EXCHANGES || this.#kept > MAX_KEPT_BYTES) {
      this.#forgetOldest();
    }
  }

  #forgetOldest(): void {
    const oldest = this.#exchanges.shift() as Exchange;
    this.#kept -= bytesOf(oldest);
    // It stays on the one it is on.
    if (this.#passes(oldest)) {
      this.cursor = Math.max(0, this.cursor - 1);
    }
  }

  #passes({ method }: Exchange): boolean {
    return this.filter === "" || method === this.filter;
  }
}
