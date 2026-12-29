//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A session that runs the shell, without another process.
 *
 * Port of `provide.uterm.shell.terminal._connector`. Unlike there, a command
 * runs beside the input that started it: what is typed meanwhile is echoed at
 * once, and nobody who sends input waits for the web. Lines run one after the
 * other, and what they answer is polled.
 */

import { sha256 } from "@noble/hashes/sha2.js";
import { bytesToHex, utf8ToBytes } from "@noble/hashes/utils.js";
import { MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, PREFERRED_PROTOCOL_VERSION } from "../bridge/contracts.ts";
import type { SessionConnector, WorkerMessage } from "../connectors/base.ts";
import { pyRepr } from "../pycompat/index.ts";
import type { LoadCodec } from "../render/codecs.ts";
import type { PictureLimits } from "../render/picture.ts";
import { shellCommands } from "./commands.ts";
import { type AnimatedResult, CommandDispatcher, type ShellCommand } from "./dispatcher.ts";
import { SHELL_COMMAND_HELP, SHELL_HELP } from "./help.ts";
import { KeptScreen } from "./kept-screen.ts";
import { CTRL_C, LineBuffer } from "./line-buffer.ts";
import { BANNER, CLEAR_SCREEN, PROMPT } from "./output.ts";
import { type Send, sendByFetch } from "./web.ts";

/** The most messages that wait to be polled before an animation waits for them. */
export const MAX_PENDING = 256;

/** What the shell works with. */
export interface UshellOptions {
  /** The session mode announced when the shell starts. */
  inputMode?: string;
  /** What makes the requests of `fetch`, `render` and `cast`. The platform's `fetch` unless one is given. */
  send?: Send | undefined;
  /** Gives the decoders of JPEG and WebP to `render`, which reads none of them without it. */
  codec?: LoadCodec | undefined;
  /** The most that a picture may be, for a host with less memory than others. */
  pictureLimits?: PictureLimits | undefined;
  /** Commands that only this host has, and those it has in place of the shell's own. */
  commands?: Readonly<Record<string, ShellCommand>> | undefined;
  /** What `env` lists. */
  context?: Readonly<Record<string, string>> | undefined;
  /** Told that something waits to be polled, for a host that does not go on asking. */
  ready?: (() => void) | undefined;
  /** Wall clock in seconds. */
  now?: (() => number) | undefined;
}

/** The shell as a session's connector. */
export class UshellConnector implements SessionConnector {
  readonly #sessionId: string;
  readonly #now: () => number;
  readonly #ready: () => void;
  readonly #dispatcher: CommandDispatcher;
  readonly #buffer = new LineBuffer();
  /** Ends what runs when the session does. */
  readonly #over = new AbortController();
  #inputMode: string;
  #connected = false;
  #flowPaused = false;
  #pending: WorkerMessage[] = [];
  /** The lines typed so far, each run after the one before it. */
  #lines: Promise<void> = Promise.resolve();
  /** How many of them have not been answered yet. */
  #running = 0;
  #animation: AbortController | undefined;
  /** What an animation drew, which goes with it if nobody has seen it. */
  readonly #drawn = new WeakSet<WorkerMessage>();
  /**
   * What was handed out so far, for whoever comes late. Not what still waits:
   * nobody has seen that, and everybody is going to.
   */
  readonly #shown = new KeptScreen();

  constructor(sessionId: string, options: UshellOptions = {}) {
    this.#sessionId = sessionId;
    this.#inputMode = options.inputMode ?? "open";
    this.#now = options.now ?? (() => Date.now() / 1000);
    this.#ready = options.ready ?? (() => undefined);
    const make = options.send ?? sendByFetch;
    const send: Send = (request) => make({ ...request, signal: AbortSignal.any([request.signal, this.#over.signal]) });
    this.#dispatcher = new CommandDispatcher({
      help: SHELL_HELP,
      commandHelp: SHELL_COMMAND_HELP,
      context: options.context ?? {},
      commands: {
        ...shellCommands(send, { codec: options.codec, limits: options.pictureLimits }),
        ...options.commands,
      },
    });
  }

  async start(): Promise<void> {
    this.#connected = true;
    this.#push(this.#hello());
    this.#push(this.#term(BANNER + PROMPT));
  }

  /**
   * Take the place of a shell that ended without notice, with `screen` for its last.
   *
   * @param typed What `typed` was then. If something went on, a new prompt waits to be polled.
   */
  goOn(screen: string, typed: string | undefined): void {
    this.#connected = true;
    this.#shown.add(screen);
    if (typed === undefined) {
      this.#pending.push(this.#term(`\r\n${PROMPT}`));
    } else {
      this.#buffer.feed(typed);
      this.#buffer.takeEcho();
    }
  }

  /** What is typed of the next line; `undefined` while a command goes on, or some output waits. */
  get typed(): string | undefined {
    const idle = this.#running === 0 && this.#animation === undefined && this.#pending.length === 0;
    return idle ? this.#buffer.currentLine() : undefined;
  }

  async stop(): Promise<void> {
    this.#connected = false;
    this.#over.abort(new Error("the session ended"));
    this.#stopAnimation();
  }

  isConnected(): boolean {
    return this.#connected;
  }

  async pollMessages(): Promise<WorkerMessage[]> {
    if (!this.#connected || this.#flowPaused) {
      return [];
    }
    return this.#handOut(this.#pending.splice(0));
  }

  /** Give messages to whoever asked, and keep their output for whoever comes late. */
  #handOut(messages: WorkerMessage[]): WorkerMessage[] {
    for (const { type, data } of messages) {
      if (type === "term") {
        this.#shown.add(String(data));
      }
    }
    return messages;
  }

  async handleInput(data: string): Promise<WorkerMessage[]> {
    this.#buffer.feed(data);
    const echo = this.#buffer.takeEcho();
    for (const line of this.#buffer.takeCompleted()) {
      this.#running += 1;
      this.#lines = this.#lines.then(() => this.#run(line));
    }
    return echo === "" ? [] : this.#handOut([this.#term(echo)]);
  }

  async #run(line: string): Promise<void> {
    if (!this.#connected) {
      return;
    }
    if (line === CTRL_C) {
      this.#stopAnimation();
    }
    const result = await this.#dispatcher.dispatch(line);
    // Before the answer waits: whoever is told of that may ask what is typed.
    this.#running -= 1;
    if (Array.isArray(result)) {
      for (const text of result) {
        this.#push(this.#term(text));
      }
    } else if (this.#connected) {
      this.#stopAnimation();
      this.#animation = new AbortController();
      void this.#play(result, this.#animation.signal);
    }
  }

  #push(message: WorkerMessage): WorkerMessage {
    this.#pending.push(message);
    this.#ready();
    return message;
  }

  /** End the animation, if there is one. Whoever ends it has the prompt or the next frames to show. */
  #stopAnimation(): void {
    this.#animation?.abort();
    this.#animation = undefined;
    this.#pending = this.#pending.filter((message) => !this.#drawn.has(message));
  }

  /** Play to the end, or until somebody ends it. */
  async #play({ frames, fps, loop }: AnimatedResult, stopped: AbortSignal): Promise<void> {
    let wake: () => void;
    stopped.addEventListener("abort", () => wake());
    const wait = () =>
      new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 1000 / fps);
        wake = () => {
          clearTimeout(timer);
          resolve();
        };
      });
    do {
      for (const frame of frames) {
        do {
          await wait();
          // While nobody can follow it stands still, and is no film of the past afterwards.
        } while ((this.#flowPaused || this.#pending.length >= MAX_PENDING) && !stopped.aborted);
        if (stopped.aborted) {
          return;
        }
        this.#drawn.add(this.#push(this.#term(frame)));
      }
    } while (loop);
    this.#animation = undefined;
    this.#push(this.#term(PROMPT));
  }

  /** The shell is always interactive: of a lease's actions it takes no note. */
  async handleControl(action: string): Promise<WorkerMessage[]> {
    if (action === "flow_pause" || action === "flow_resume") {
      this.#flowPaused = action === "flow_pause";
    }
    return action === "snapshot_request" ? [this.snapshot()] : [];
  }

  async getSnapshot(): Promise<WorkerMessage> {
    return this.snapshot();
  }

  /** The screen, without waiting for it. */
  snapshot(): WorkerMessage {
    const screen = this.#shown.text;
    return {
      type: "snapshot",
      screen,
      // Of an empty screen a viewer takes it as it is, and the welcome comes next.
      cursor: screen === "" ? { x: 0, y: 0 } : { x: [...PROMPT, ...this.#buffer.currentLine()].length, y: 1 },
      cols: 80,
      rows: 24,
      screen_hash: bytesToHex(sha256(utf8ToBytes(screen))).slice(0, 16),
      cursor_at_end: true,
      has_trailing_space: false,
      prompt_detected: { prompt_id: "ushell_prompt" },
      ts: this.#now(),
    };
  }

  async getAnalysis(): Promise<string> {
    return [
      `[ushell analysis — session: ${this.#sessionId}]`,
      `connected: ${this.#connected ? "True" : "False"}`,
      `current_line: ${pyRepr(this.#buffer.currentLine())}`,
    ].join("\n");
  }

  async clear(): Promise<WorkerMessage[]> {
    this.#buffer.clear();
    return this.#handOut([this.#term(CLEAR_SCREEN + PROMPT)]);
  }

  /** A welcome still waiting for the first poll must not undo this change. */
  async setMode(mode: string): Promise<WorkerMessage[]> {
    this.#inputMode = mode;
    for (const message of this.#pending) {
      if (message.type === "worker_hello") message.input_mode = mode;
    }
    return [this.#hello()];
  }

  #term(data: string): WorkerMessage {
    return { type: "term", data, ts: this.#now() };
  }

  #hello(): WorkerMessage {
    return {
      type: "worker_hello",
      input_mode: this.#inputMode,
      ts: this.#now(),
      protocol: { min: MIN_PROTOCOL_VERSION, max: MAX_PROTOCOL_VERSION, preferred: PREFERRED_PROTOCOL_VERSION },
    };
  }
}
