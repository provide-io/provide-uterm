//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a browser is still to be sent, when it reads more slowly than its session prints.
 *
 * Port of the Python module `provide.uterm.server.bridge.browser_outbox`. A
 * send waits for as long as the browser does not read, and whoever sends to a
 * session sends to every browser of it. So each browser has an outbox: a send
 * that does not go out at once is left to it, the frames after it wait there in
 * order, and nobody else notices.
 *
 * While every browser of a session is well behind, whoever sends waits, so that
 * a program does not print faster than anybody can read. One that does not read
 * at all is not waited for.
 *
 * The outbox has a bound. Past it the terminal output in it is dropped, and so
 * is what follows, until the browser reads again: then it is sent the last
 * screen, and the worker is asked for a new one. The other frames are kept,
 * since nothing repeats them. A browser that is behind by the bound with those
 * alone, or reads nothing for the time after which an idle connection ends, is
 * closed; when it connects again, it is told everything anew.
 */

import { DLE, STX } from "../../control-channel/index.ts";
import type { Logger } from "../../telemetry/index.ts";
import type { SocketConnection } from "./connection.ts";

/** How many characters may wait for one browser. */
export const MAX_WAITING_CHARS = 2 ** 20;
/** With how many it is well behind. */
export const FAR_BEHIND_CHARS = MAX_WAITING_CHARS / 4;
const CLOSE_TOO_SLOW = 1013;
const TOO_SLOW = "reading too slowly";

/** How long a send is waited for before it is left to the outbox. One to a browser that keeps up is done at once. */
export const PATIENCE_MS = 20;
/**
 * How long a sender waits for browsers that are all well behind. Those that took
 * nothing meanwhile are not reading. It is less than the hub gives a send.
 */
export const HOLD_UP_MS = 2000;
/** How long what waits may take to go out before a close. */
export const LAST_WORDS_MS = 1000;

const SNAPSHOT = /"type":\s*"snapshot"/;

/**
 * Whether a frame is terminal output, which the next screen makes up for.
 *
 * A quote within a string is escaped, so what is found is no text on the screen.
 */
const isOutput = (text: string): boolean => !text.startsWith(DLE + STX) || SNAPSHOT.test(text);

/** Whether `work` is done within `ms`. Fails when it fails by then. */
async function within(work: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<boolean>((resolve) => {
    timer = setTimeout(resolve, ms, false);
  });
  try {
    return await Promise.race([work.then(() => true), late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Something to wait for until somebody ends it. */
function held(): { over: Promise<void>; end: () => void } {
  let end: () => void;
  const over = new Promise<void>((resolve) => {
    end = resolve;
  });
  return { over, end: () => end() };
}

/** The outboxes of one session, and whether to print more for them. */
export class SessionPace {
  readonly outboxes = new Set<BrowserOutbox>();
  /** Kept while all browsers that read are well behind: what a sender waits for. */
  #held: ReturnType<typeof held> | undefined;

  /** Say anew whether to go on, after an outbox changed. */
  look(): void {
    const reading = [...this.outboxes].filter((outbox) => outbox.reading);
    if (reading.length > 0 && reading.every((outbox) => outbox.farBehind)) {
      this.#held ??= held();
    } else {
      this.#held?.end();
      this.#held = undefined;
    }
  }

  /** Wait until a browser keeps up, or none is reading. False when that takes longer than `ms`. */
  async goOn(ms: number): Promise<boolean> {
    return this.#held === undefined || within(this.#held.over, ms);
  }
}

/** The connection to a browser, as the conversation with it knows it. */
export type BrowserConnection = Pick<SocketConnection, "receive" | "sendText" | "close">;
/** One whose sends take as long as the browser does not read. */
export type SlowConnection = Pick<SocketConnection, "receive" | "deliver" | "close">;

/** What an outbox asks of the session that its browser is in. */
export interface OutboxOptions {
  /** After how many seconds without a read a browser is given up. */
  idleS: number;
  /** The frame of the last screen, as this browser may see it. */
  lastScreen(): Promise<string | undefined>;
  /** Ask the worker for a new screen. */
  askForScreen(): Promise<unknown>;
  logger: Logger;
}

/** Sends to one browser in place of `under`, its connection. */
export class BrowserOutbox implements BrowserConnection {
  readonly #under: SlowConnection;
  readonly #pace: SessionPace;
  readonly #options: OutboxOptions;
  #waiting: { text: string; output: boolean }[] = [];
  #waitingChars = 0;
  /** A send is under way, or left to the writer. */
  #busy = false;
  /** Output was dropped since the last screen. */
  #missed = false;
  #ended = false;
  /** It took nothing while a sender waited. */
  #stuck = false;
  #taken = 0;
  #writer: Promise<void> | undefined;
  #closing: Promise<void> | undefined;

  constructor(under: SlowConnection, pace: SessionPace, options: OutboxOptions) {
    this.#under = under;
    this.#pace = pace;
    this.#options = options;
    pace.outboxes.add(this);
    pace.look();
  }

  /** Whether the browser gets all the output, if late. */
  get reading(): boolean {
    return !(this.#stuck || this.#missed || this.#ended);
  }

  /** Whether so much waits that no more should be printed if nobody else keeps up. */
  get farBehind(): boolean {
    return this.#waitingChars > FAR_BEHIND_CHARS;
  }

  async receive(idleS: number): Promise<string | undefined> {
    const message = this.#closing === undefined ? await this.#under.receive(idleS) : undefined;
    return this.#closing === undefined ? message : undefined;
  }

  async sendText(text: string): Promise<void> {
    if (this.#ended || this.#closing !== undefined) {
      throw new Error("connection closed");
    }
    if (this.#busy) {
      this.#keep(text);
      this.#pace.look();
      await this.#holdUp();
      return;
    }
    this.#busy = true;
    const sending = this.#under.deliver(text);
    let isDone = true;
    try {
      isDone = await within(sending, PATIENCE_MS);
    } finally {
      if (isDone && this.#waiting.length === 0 && !this.#missed) {
        this.#busy = false;
      } else {
        this.#writer = this.#write(sending);
      }
    }
  }

  /** End the connection, once what waits has gone out or had its time to. */
  close(code: number, reason?: string): void {
    this.#closing ??= (async () => {
      if (this.#writer !== undefined) {
        await within(this.#writer, LAST_WORDS_MS);
        this.#dropAll();
      }
      this.#under.close(code, reason);
    })();
  }

  /** Send nothing more: the conversation is over, once its last words are out. */
  async stop(): Promise<void> {
    await this.#closing;
    this.#dropAll();
    this.#pace.outboxes.delete(this);
    this.#pace.look();
  }

  /** Wait while all of the session are well behind. */
  async #holdUp(): Promise<void> {
    const taken = this.#taken;
    if (!(await this.#pace.goOn(HOLD_UP_MS))) {
      this.#stuck = this.#taken === taken;
      this.#pace.look();
    }
  }

  #keep(text: string): void {
    const output = isOutput(text);
    if (output && this.#missed) {
      return;
    }
    this.#waiting.push({ text, output });
    this.#waitingChars += text.length;
    if (this.#waitingChars <= MAX_WAITING_CHARS) {
      return;
    }
    const others = this.#waiting.filter((waiting) => !waiting.output);
    this.#missed ||= others.length < this.#waiting.length;
    this.#waiting = others;
    this.#waitingChars = others.reduce((sum, waiting) => sum + waiting.text.length, 0);
    if (this.#waitingChars > MAX_WAITING_CHARS) {
      this.#dropAll();
    }
  }

  #dropAll(): void {
    this.#ended = true;
    this.#missed = false;
    this.#waiting = [];
    this.#waitingChars = 0;
    this.#pace.look();
  }

  /** Send what waits, one after the other, until nothing does. */
  async #write(first: Promise<void>): Promise<void> {
    try {
      await this.#inTime(first);
      while (this.#waiting.length > 0 || this.#missed) {
        await (this.#missed ? this.#catchUp() : this.#next());
      }
    } catch (error) {
      // It has gone, or read nothing for too long, or the screen may not be shown.
      this.#options.logger.warn({ error }, "browser_outbox_ended");
      this.#dropAll();
    }
    if (this.#ended) {
      this.#under.close(CLOSE_TOO_SLOW, TOO_SLOW);
    } else {
      this.#writer = undefined;
      this.#busy = false;
    }
  }

  async #next(): Promise<void> {
    const { text } = this.#waiting.shift() as { text: string };
    this.#waitingChars -= text.length;
    await this.#inTime(this.#under.deliver(text));
  }

  /** Send the last screen in place of the output that was dropped. */
  async #catchUp(): Promise<void> {
    const screen = await this.#options.lastScreen();
    // What comes from here on is newer than that screen.
    this.#missed = false;
    this.#pace.look();
    if (screen !== undefined) {
      await this.#inTime(this.#under.deliver(screen));
    }
    await this.#options.askForScreen();
  }

  async #inTime(sending: Promise<void>): Promise<void> {
    if (!(await within(sending, this.#options.idleS * 1000))) {
      throw new Error(TOO_SLOW);
    }
    this.#taken += 1;
    this.#stuck = false;
    this.#pace.look();
  }
}
