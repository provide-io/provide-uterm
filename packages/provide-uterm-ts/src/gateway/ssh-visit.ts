//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What somebody sees who came in through an SSH gateway.
 *
 * Who they are, which sessions they may open, and then the one they chose. This
 * is written against {@link VisitorTerminal}, which `ssh-login-server.ts` makes
 * of an SSH channel.
 *
 * Port of `provide.uterm.gateway.ssh_visit`.
 */

import { applyColorMode, type ColorMode } from "../colors/index.ts";
import {
  type ControlFrameChunk,
  ControlFrameDecoder,
  ControlFrameProtocolError,
  encodeTerminalData,
} from "../control-channel/index.ts";
import { withoutControls } from "../sshlogin/index.ts";
import { getLogger } from "../telemetry/index.ts";
import {
  NoAnswerError,
  NoSshLoginError,
  NotLetInError,
  NotOpenedError,
  type Person,
  type ServerClient,
  type SocketEnd,
  type TerminalSocket,
  type Visitor,
} from "./server-client.ts";

/** How long things take. */
export interface VisitTimes {
  /** How long somebody may look at the list of sessions. */
  choiceMs: number;
  reconnectDelayMs: number;
  /** A connection that lasted this long was one: the attempts are counted anew. */
  steadyMs: number;
}

export const VISIT_TIMES: Readonly<VisitTimes> = { choiceMs: 300_000, reconnectDelayMs: 3000, steadyMs: 60_000 };
export const MAX_RECONNECTS = 12;

/** The server's close code for a key that opens nothing any more. */
const KEY_ENDED = 4403;
const NORMAL_CLOSURE = 1000;
const POLICY_VIOLATION = 1008;

const CTRL_C = 0x03;
const CTRL_D = 0x04;
const ESCAPE = 0x1b;
const CR = 0x0d;
const LF = 0x0a;
const ERASE: readonly number[] = [0x08, 0x7f];
const MAX_DIGITS = 6;
/** How much is typed into a session in one message; the server takes 10,000 characters. */
const PIECES = /[\s\S]{1,4096}/gu;

export const CANNOT_ASK = "The server cannot be asked at the moment. Please try again later.";
export const NO_SSH_LOGIN = "This server has no SSH login.";
export const NOT_LET_IN = "The server does not let you in with this key.";
export const NO_SESSIONS = "There is no session that you may open.";
export const LOST = "The connection to the server is lost. Trying again; Ctrl-C leaves.";
export const NOT_OPENED = "The session cannot be opened.";

/** The visitor has gone. Nothing went wrong. */
export class VisitorLeftError extends Error {}

/** The terminal of the visitor. */
export interface VisitorTerminal {
  readonly rows: number;
  readonly colorMode: ColorMode;
  /** What was typed; nothing when they type no more. Only asked again when it has answered. */
  read(): Promise<Uint8Array | undefined>;
  /** @throws {VisitorLeftError} If they have gone. */
  write(data: Uint8Array): Promise<void>;
  /** Aborted when they have gone. */
  readonly gone: AbortSignal;
}

/** What a visit asks of the server. */
export type VisitedServer = Pick<ServerClient, "person" | "terminal">;

const say = (terminal: VisitorTerminal, text: string) => terminal.write(Buffer.from(`${text}\r\n`));

/** Resolves never: one of several that are waited for has nothing to say. */
const never = () => new Promise<never>(() => undefined);

/** `work`, or `otherwise` if that takes longer than `ms`. */
async function within<T, U>(work: Promise<T>, ms: number, otherwise: U): Promise<T | U> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<U>((resolve) => {
    timer = setTimeout(() => resolve(otherwise), ms);
  });
  try {
    return await Promise.race([work, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** What whoever wants in is told when the server gave no answer. */
export function whyNotAsked(error: unknown): string {
  return error instanceof NoSshLoginError ? NO_SSH_LOGIN : CANNOT_ASK;
}

/** Take somebody to the session `wanted`, or to one they choose; the exit status. */
export async function visit(
  terminal: VisitorTerminal,
  server: VisitedServer,
  visitor: Visitor,
  wanted: string,
  times: VisitTimes = VISIT_TIMES,
): Promise<number> {
  try {
    const person = await server.person(visitor);
    await say(terminal, `Signed in as ${withoutControls(person.subject)} (${withoutControls(person.role)})`);
    const keyboard = new Keyboard(terminal);
    const sessionId = await choose(terminal, keyboard, person, wanted, times);
    if (sessionId === undefined) {
      await say(terminal, NO_SESSIONS);
      return 1;
    }
    return await stay(terminal, keyboard, () => server.terminal(visitor, sessionId), times);
  } catch (error) {
    if (error instanceof VisitorLeftError) {
      return 0;
    }
    if (!(error instanceof NotLetInError || error instanceof NoAnswerError)) {
      throw error;
    }
    await say(terminal, error instanceof NotLetInError ? NOT_LET_IN : whyNotAsked(error));
    return 1;
  }
}

/**
 * What the visitor types, read one piece ahead.
 *
 * It outlives any one socket: what was read when that ended is still there.
 */
class Keyboard {
  readonly #terminal: VisitorTerminal;
  #next: Promise<Uint8Array | undefined> | undefined;

  constructor(terminal: VisitorTerminal) {
    this.#terminal = terminal;
  }

  /** What comes next, which stays there until it is taken. */
  async peek(): Promise<Uint8Array> {
    this.#next ??= this.#terminal.read();
    const typed = await this.#next;
    if (typed === undefined) {
      throw new VisitorLeftError();
    }
    return typed;
  }

  take(): void {
    this.#next = undefined;
  }

  /** Let `typed` come next, which was taken already. */
  giveBack(typed: Uint8Array): void {
    this.#next = Promise.resolve(typed);
  }

  /** Wait with no session to type into: what is typed goes nowhere, but Ctrl-C leaves. */
  async idle(ms: number): Promise<void> {
    let isOver = false;
    const drop = async () => {
      for (;;) {
        const typed = await this.peek();
        if (isOver) {
          return;
        }
        this.take();
        if (typed.includes(CTRL_C)) {
          throw new VisitorLeftError();
        }
      }
    };
    await within(drop(), ms, undefined);
    isOver = true;
  }
}

// --- choosing ---------------------------------------------------------------

/** The session to open, or nothing if there is none. */
async function choose(
  terminal: VisitorTerminal,
  keyboard: Keyboard,
  { sessions }: Person,
  wanted: string,
  { choiceMs }: VisitTimes,
): Promise<string | undefined> {
  if (sessions.length === 0 || sessions.some(({ sessionId }) => sessionId === wanted)) {
    return sessions.length === 0 ? undefined : wanted;
  }
  // The same for a name that is no session and for one they may not open.
  await say(terminal, "The sessions you may open:");
  for (const [index, session] of sessions.entries()) {
    const [name, id] = [withoutControls(session.displayName), withoutControls(session.sessionId)];
    await say(terminal, `${String(index + 1).padStart(4)}  ${name}${id === name ? "" : `  (${id})`}`);
  }
  const chosen = async () => {
    for (;;) {
      await terminal.write(Buffer.from("Number, or q to leave: "));
      const answer = await line(terminal, keyboard);
      if (answer === "q") {
        throw new VisitorLeftError();
      }
      const session = sessions[Number(answer) - 1];
      if (session !== undefined) {
        return session.sessionId;
      }
    }
  };
  const sessionId = await within(chosen(), choiceMs, undefined);
  if (sessionId === undefined) {
    await say(terminal, "");
    throw new VisitorLeftError();
  }
  return sessionId;
}

/** A number or `q`, as far as Enter. What was typed after it stays with the keyboard. */
async function line(terminal: VisitorTerminal, keyboard: Keyboard): Promise<string> {
  let text = "";
  for (;;) {
    const typed = await keyboard.peek();
    keyboard.take();
    if (typed.includes(ESCAPE)) {
      // An arrow or a function key says nothing here, and has digits in it.
      continue;
    }
    for (const [index, key] of typed.entries()) {
      const char = String.fromCharCode(key);
      if (key === CR || key === LF) {
        const rest = index + (key === CR && typed[index + 1] === LF ? 2 : 1);
        keyboard.giveBack(typed.subarray(rest));
        await terminal.write(Buffer.from("\r\n"));
        return text;
      }
      if (key === CTRL_C || key === CTRL_D) {
        await terminal.write(Buffer.from("\r\n"));
        throw new VisitorLeftError();
      }
      if (ERASE.includes(key)) {
        if (text !== "") {
          text = text.slice(0, -1);
          await terminal.write(Buffer.from("\b \b"));
        }
      } else if (char === "q" ? text === "" : /\d/.test(char) && text !== "q" && text.length < MAX_DIGITS) {
        text += char;
        await terminal.write(Buffer.from(char));
      }
    }
  }
}

// --- the session ------------------------------------------------------------

/** Keep the visitor in the session, across lost connections, until it or they end. */
async function stay(
  terminal: VisitorTerminal,
  keyboard: Keyboard,
  open: () => Promise<TerminalSocket>,
  { steadyMs, reconnectDelayMs }: VisitTimes,
): Promise<number> {
  const screen = new Screen(terminal);
  let lost = 0;
  for (;;) {
    const began = performance.now();
    const end = await onOneSocket(terminal, keyboard, screen, open);
    if (end?.code === NORMAL_CLOSURE) {
      return 0;
    }
    if (end?.code === KEY_ENDED) {
      await say(terminal, `\r\nThe server has ended this connection: ${withoutControls(end.reason)}`);
      return 1;
    }
    if (end?.code === POLICY_VIOLATION) {
      await say(terminal, NOT_OPENED);
      return 1;
    }
    lost = performance.now() - began >= steadyMs ? 1 : lost + 1;
    if (lost > MAX_RECONNECTS) {
      throw new NoAnswerError();
    }
    getLogger("provide.uterm.gateway").info({ code: end?.code, attempt: lost }, "gateway_reconnect");
    await say(terminal, `\r\n${LOST}`);
    await keyboard.idle(reconnectDelayMs);
  }
}

/** Have the session on one socket. How that ended, or nothing if there was none or it cannot be read. */
async function onOneSocket(
  terminal: VisitorTerminal,
  keyboard: Keyboard,
  screen: Screen,
  open: () => Promise<TerminalSocket>,
): Promise<SocketEnd | undefined> {
  let socket: TerminalSocket;
  try {
    socket = await open();
  } catch (error) {
    if (error instanceof NotOpenedError) {
      // Said before there is a socket; what a full server says comes after it.
      return { code: POLICY_VIOLATION, reason: "" };
    }
    if (error instanceof NoAnswerError) {
      return undefined;
    }
    throw error;
  }
  try {
    return await relay(terminal, socket, screen, keyboard);
  } finally {
    await socket.close();
  }
}

/** Pass everything both ways, until the server ends it or the visitor goes. */
async function relay(
  terminal: VisitorTerminal,
  socket: TerminalSocket,
  screen: Screen,
  keyboard: Keyboard,
): Promise<SocketEnd | undefined> {
  const over = new AbortController();
  const show = async () => {
    const decoder = new ControlFrameDecoder();
    for await (const message of socket.messages) {
      let events: ControlFrameChunk[];
      try {
        events = decoder.feed(message);
      } catch (error) {
        if (error instanceof ControlFrameProtocolError) {
          return undefined;
        }
        throw error;
      }
      for (const event of events) {
        await terminal.write(screen.paint(event));
      }
    }
    return socket.ended;
  };
  const send = async (): Promise<never> => {
    // A character that arrives in pieces is waited for.
    const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
    for (;;) {
      const typed = await keyboard.peek();
      if (over.signal.aborted) {
        // It is for nobody any more.
        return never();
      }
      keyboard.take();
      for (const piece of decoder.decode(typed, { stream: true }).match(PIECES) ?? []) {
        try {
          await socket.send(encodeTerminalData(piece));
        } catch {
          // What the server said before it closed is still to be shown.
          return never();
        }
      }
    }
  };
  const left = new Promise<never>((_resolve, reject) => {
    const leave = () => reject(new VisitorLeftError());
    terminal.gone.addEventListener("abort", leave, { signal: over.signal });
    if (terminal.gone.aborted) {
      leave();
    }
  });
  try {
    return await Promise.race([show(), send(), left]);
  } finally {
    over.abort();
  }
}

/** Reset, clear and home: the state a snapshot is painted from. */
const PREAMBLE = "\x1b[!p\x1b[2J\x1b[H";

const text = (value: unknown) => (typeof value === "string" ? value : "");

/**
 * Puts the cursor where a snapshot of plain text says it is.
 *
 * A screen with escape sequences does that itself.
 */
function cursorOf(screen: string, cursor: unknown): string {
  const { x, y } = (cursor ?? {}) as { x?: unknown; y?: unknown };
  const isPlace = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0;
  return screen.includes("\x1b") || !isPlace(x) || !isPlace(y) ? "" : `\x1b[${y + 1};${x + 1}H`;
}

/** What somebody has to know although it is no terminal output. */
function notice(frame: Record<string, unknown>): string {
  const told = (about: string) => `\r\n[uterm] ${about}\r\n`;
  switch (frame.type) {
    case "approval_pending":
      return told("What you typed waits for an approval.");
    case "worker_disconnected":
      return told("The session is offline.");
    case "error":
      return told(`Error: ${withoutControls(text(frame.message))}`);
    default:
      return "";
  }
}

/** Makes terminal output of what the server sends, as the web page does. */
class Screen {
  readonly #terminal: VisitorTerminal;
  #isPainted = false;

  constructor(terminal: VisitorTerminal) {
    this.#terminal = terminal;
  }

  paint(event: ControlFrameChunk): Uint8Array {
    const shown = applyColorMode(this.#outputOf(event), this.#terminal.colorMode);
    // Half of a character has no bytes.
    return Buffer.from(shown.replace(/\p{Cs}/gu, "?"));
  }

  #outputOf(event: ControlFrameChunk): string {
    if (event.kind === "data") {
      return event.data;
    }
    const { control } = event;
    if (control.type === "term") {
      return text(control.data);
    }
    return control.type === "snapshot" ? this.#snapshot(control) : notice(control);
  }

  #snapshot(frame: Record<string, unknown>): string {
    const screen = text(frame.screen);
    const painted = PREAMBLE + screen.replaceAll("\n", "\r\n") + cursorOf(screen, frame.cursor);
    if (this.#isPainted) {
      return painted;
    }
    // What was written so far moves up out of sight instead of being erased.
    this.#isPainted = true;
    return "\r\n".repeat(this.#terminal.rows) + painted;
  }
}
