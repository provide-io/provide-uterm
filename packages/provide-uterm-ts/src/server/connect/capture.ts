//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A login that runs already, watched through the capture library in it.
 *
 * Port of `provide.uterm.pty.capture_connector`. Nothing is started here: the
 * library writes what the shell draws to a socket this listens on, and from
 * that the screen is drawn.
 *
 * A producer may name the socket that takes keystrokes, and the reference
 * takes that from the login's own processes alone. Which process is at the
 * other end is not something Node can ask of a socket, so here every such
 * announcement is refused, as the reference refuses it on a system that cannot
 * say either. An admin can still set `stdin_socket_path`.
 */

import { createHash } from "node:crypto";
import { connect, type Socket } from "node:net";
import type { SessionConnector, WorkerMessage } from "../../connectors/index.ts";
import { pyBool } from "../../connectors/index.ts";
import { TerminalEmulator } from "../../emulator/index.ts";
import {
  CAPTURE_SOCKET_MODE,
  CAPTURE_SOCKET_MODES,
  type CaptureGeometry,
  CHANNEL_CONNECT,
  CHANNEL_GEOMETRY,
  CHANNEL_INPUT,
  CHANNEL_STATS,
  CHANNEL_STDIN,
  CHANNEL_STDOUT,
  parseGeometry,
  parseInputPath,
  validateSocketPath,
} from "../../pty/index.ts";
import { pyInt, pyRepr } from "../../pycompat/index.ts";
import type { Logger } from "../../telemetry/index.ts";
import { within, writeAll } from "./byte-reader.ts";
import { CaptureSocket } from "./capture-socket.ts";

const CONFIG_KEYS: ReadonlySet<string> = new Set([
  "socket_path",
  "cols",
  "rows",
  "connect_timeout_s",
  "input_mode",
  "stdin_socket_path",
  "socket_mode",
]);

/** The longest side of a screen. */
const MAX_SIDE = 2048;
const MAX_CONNECT_TIMEOUT_S = 3600;
const BUFFER_MAX = 65_536;
const CONNECT_LOG_MAX = 100;
const CONNECT_TEXT_MAX = 1024;
const STATS_MAX = 200;
/** The most rows of scrollback kept, whatever is asked for. */
const SCROLLBACK_MAX = 100_000;

/**
 * Erase the display, switch to the alternate screen, or a full reset: a
 * full-screen program begins every whole paint with one, so the output after
 * the last of them draws the screen from nothing.
 */
const FULL_CLEAR = /\x1b\[2J|\x1b\[\?1049h|\x1bc/g;
/** Of that output, how much is kept for a program that never clears again. */
const REDRAW_MAX = 512 * 1024;

/** What a `connector_config` says. */
interface Settings {
  socketPath: string;
  socketMode: number;
  stdinPath: string | undefined;
  size: CaptureGeometry;
  timeoutMs: number;
}

/**
 * Read a configuration, whole, before any of it is used.
 *
 * @param size What a side is that it does not name.
 * @throws {Error} On one that no capture can have.
 */
function settingsOf(config: Readonly<Record<string, unknown>>, size: CaptureGeometry): Settings {
  const unknown = Object.keys(config).filter((key) => !CONFIG_KEYS.has(key));
  if (unknown.length > 0) {
    throw new Error(`unknown config keys for CaptureConnector: [${unknown.sort().map(pyRepr).join(", ")}]`);
  }
  if (config.socket_path === undefined) {
    throw new Error("CaptureConnector requires 'socket_path' in connector_config");
  }
  const text = (key: string): string => {
    const value = config[key] ?? "";
    if (typeof value !== "string") {
      throw new Error(`${key} must be a string`);
    }
    return value;
  };
  const side = (key: "cols" | "rows"): number => {
    const value = pyInt(config[key] ?? size[key]);
    if (value === undefined || value < 1 || value > MAX_SIDE) {
      throw new Error(`${key} must be a whole number between 1 and ${MAX_SIDE}`);
    }
    return value;
  };
  const socketMode = config.socket_mode ?? CAPTURE_SOCKET_MODE;
  if (!CAPTURE_SOCKET_MODES.includes(socketMode as number)) {
    throw new Error("capture socket mode must be 0o600 or 0o660");
  }
  const timeout = Number(config.connect_timeout_s ?? 5);
  if (!(timeout > 0 && timeout <= MAX_CONNECT_TIMEOUT_S)) {
    throw new Error(`connect_timeout_s must be a number above 0 and up to ${MAX_CONNECT_TIMEOUT_S}`);
  }
  const socketPath = text("socket_path");
  validateSocketPath(socketPath);
  return {
    socketPath,
    socketMode: socketMode as number,
    stdinPath: text("stdin_socket_path") || undefined,
    size: { cols: side("cols"), rows: side("rows") },
    timeoutMs: timeout * 1000,
  };
}

/** The one keystroke socket that belongs to a capture socket. */
function stdinPathFor(capturePath: string): string {
  return `${capturePath.replace(/\.sock$/, "")}.stdin.sock`;
}

/** What a capture session carries over a restart, of its connector or of the server. */
export interface KeepsScreen {
  /** Keep up to `lines` rows of scrollback, going on from `rows`, the newest kept so far. */
  keepScrollback(lines: number, rows: readonly string[]): void;
  /** The rows that scrolled off the top of the screen, oldest first. */
  scrollback(): string[];
  /** Start from a screen that this session has shown before. */
  restoreScreen(screen: string, cols: number, rows: number): void;
}

/** The `pty_capture` connector. */
export class CaptureConnector implements SessionConnector, KeepsScreen {
  readonly #logger: Logger;
  readonly #sessionId: string;
  readonly #capture: CaptureSocket;
  #settings: Settings;
  /** What the terminal is, whatever was configured: whoever owns it may have said. */
  #size: CaptureGeometry;
  #connected = false;
  #emulator: TerminalEmulator;
  /** Output since the last full clear, from which a screen of another size is drawn. */
  #redraw = "";
  #scrollback: string[] = [];
  #scrollbackMax = 0;
  /** One for all of the output: a character can be split between two frames. */
  readonly #decoder = new TextDecoder("utf-8", { ignoreBOM: true });
  #bufferLength = 0;
  /** What no viewer was sent yet. */
  #pending = "";
  readonly #connects: string[] = [];
  #keystrokes = 0;
  #stats = "";
  #stdin: Socket | undefined;

  /** @throws {Error} On a configuration that no capture can have. */
  constructor(sessionId: string, config: Readonly<Record<string, unknown>>, logger: Logger) {
    this.#logger = logger;
    this.#sessionId = sessionId;
    this.#settings = settingsOf(config, { cols: 80, rows: 24 });
    this.#size = this.#settings.size;
    this.#capture = new CaptureSocket(this.#settings.socketPath, this.#settings.socketMode, logger);
    this.#emulator = this.#draw("");
  }

  async start(): Promise<void> {
    await this.#capture.start();
    this.#connected = true;
  }

  async stop(): Promise<void> {
    this.#connected = false;
    this.#closeStdin();
    await this.#capture.stop();
  }

  isConnected(): boolean {
    return this.#connected;
  }

  /** Take everything that has come. */
  async pollMessages(): Promise<WorkerMessage[]> {
    let size = this.#size;
    for (let frame = this.#capture.read(); frame !== undefined; frame = this.#capture.read()) {
      if (frame.channel === CHANNEL_STDOUT) {
        this.#ingest(frame.data);
      } else if (frame.channel === CHANNEL_STDIN) {
        this.#keystrokes += 1;
      } else if (frame.channel === CHANNEL_CONNECT) {
        this.#connects.push(new TextDecoder().decode(frame.data).slice(0, CONNECT_TEXT_MAX));
        this.#connects.splice(0, this.#connects.length - CONNECT_LOG_MAX);
      } else if (frame.channel === CHANNEL_STATS) {
        this.#stats = new TextDecoder().decode(frame.data).slice(0, STATS_MAX);
      } else if (frame.channel === CHANNEL_GEOMETRY) {
        size = parseGeometry(frame.data) ?? size;
      } else if (frame.channel === CHANNEL_INPUT) {
        this.#refuseAnnounced(frame.data);
      }
    }
    const messages: WorkerMessage[] = [];
    if (this.#pending !== "") {
      messages.push({ type: "term", data: this.#pending });
      this.#pending = "";
    }
    // Once for all that came, and after the output: what is drawn anew holds
    // it, and a viewer given it afterwards would draw it twice.
    if (this.#resize(size)) {
      messages.push(this.#snapshot());
    }
    return messages;
  }

  /** Say why keystrokes will not go where a producer wants them. */
  #refuseAnnounced(payload: Uint8Array): void {
    // An admin's path counts for more, and says so to nobody.
    const announced = this.#settings.stdinPath === undefined ? parseInputPath(payload) : null;
    if (announced === null || announced === "") {
      return;
    }
    const reason = announced === stdinPathFor(this.#settings.socketPath) ? "peer_unverifiable" : "path";
    this.#logger.warn({ session_id: this.#sessionId, reason }, "capture_input_refused");
  }

  /** The library sees output before the terminal's driver makes each bare line feed a new line. */
  #ingest(data: Uint8Array): void {
    const text = this.#decoder.decode(data, { stream: true }).replaceAll("\r\n", "\n").replaceAll("\n", "\r\n");
    this.#pending += text;
    this.#bufferLength = Math.min(this.#bufferLength + [...text].length, BUFFER_MAX);
    this.#emulator.process(new TextEncoder().encode(text));
    const cleared = [...text.matchAll(FULL_CLEAR)].at(-1);
    this.#redraw = cleared === undefined ? (this.#redraw + text).slice(-REDRAW_MAX) : text.slice(cleared.index);
  }

  /** A screen of the size there is, on which `output` was printed. */
  #draw(output: string): TerminalEmulator {
    const emulator = new TerminalEmulator({ ...this.#size, receiveEncoding: "utf-8" });
    emulator.process(new TextEncoder().encode(output));
    this.#emulator = emulator;
    // Only now: what this scrolled off was kept when it was new.
    this.#watchScrollback();
    return emulator;
  }

  #watchScrollback(): void {
    const keep = (row: string) => {
      this.#scrollback.push(row);
      // Now and then, so that not each row moves all of them.
      if (this.#scrollback.length >= 2 * this.#scrollbackMax) {
        this.#scrollback = this.scrollback();
      }
    };
    // A row is not rendered only to be dropped.
    this.#emulator.setScrollbackSink(this.#scrollbackMax > 0 ? keep : undefined);
  }

  /** @returns Whether that is another size than before. */
  #resize(size: CaptureGeometry): boolean {
    if (size.cols === this.#size.cols && size.rows === this.#size.rows) {
      return false;
    }
    this.#size = size;
    // Drawn anew: what the old size cut off is gone from the old screen.
    this.#draw(this.#redraw);
    return true;
  }

  /**
   * Take new settings while it runs. Whoever makes a capture session knows
   * only the socket: the size and the keystroke socket come later.
   *
   * @returns False for another capture socket: the program writes to this one.
   */
  reconfigure(config: Readonly<Record<string, unknown>>): boolean {
    const before = this.#settings;
    const settings = settingsOf(config, before.size);
    if (settings.socketPath !== before.socketPath || settings.socketMode !== before.socketMode) {
      return false;
    }
    this.#settings = settings;
    if (settings.stdinPath !== before.stdinPath) {
      this.#closeStdin();
    }
    // A size that was configured before is not asked for again: the terminal
    // may have said otherwise since.
    if (settings.size.cols !== before.size.cols || settings.size.rows !== before.size.rows) {
      this.#resize(settings.size);
    }
    return true;
  }

  keepScrollback(lines: number, rows: readonly string[]): void {
    this.#scrollbackMax = Math.min(lines, SCROLLBACK_MAX);
    this.#scrollback = [...rows];
    this.#watchScrollback();
  }

  scrollback(): string[] {
    return this.#scrollbackMax === 0 ? [] : this.#scrollback.slice(-this.#scrollbackMax);
  }

  restoreScreen(screen: string, cols: number, rows: number): void {
    // Its rows are joined with a line feed, which moves a terminal down and not to the left.
    this.#redraw = screen.replaceAll("\n", "\r\n").slice(-REDRAW_MAX);
    this.#size = { cols, rows };
    this.#draw(this.#redraw);
  }

  /** Pass what somebody typed on, if there is a way to the program. */
  async handleInput(data: string): Promise<WorkerMessage[]> {
    const bytes = new TextEncoder().encode(data);
    // Again on a new connection, when the last one had ended.
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const stdin = await this.#openStdin();
      if (stdin === undefined || (await this.#type(stdin, bytes))) {
        break;
      }
      this.#closeStdin();
    }
    return [];
  }

  /** @returns False when nobody took it. */
  async #type(stdin: Socket, bytes: Uint8Array): Promise<boolean> {
    try {
      // One that takes nothing keeps nobody waiting for ever.
      if (
        (await within(
          writeAll(stdin, bytes).then(() => true),
          this.#settings.timeoutMs,
        )) === undefined
      ) {
        this.#closeStdin();
      }
      return true;
    } catch {
      return false;
    }
  }

  async #openStdin(): Promise<Socket | undefined> {
    const { stdinPath: path, timeoutMs } = this.#settings;
    if (path === undefined || !this.#connected) {
      return undefined;
    }
    if (this.#stdin?.writable) {
      return this.#stdin;
    }
    const stdin = connect({ path });
    // Nothing it says is read, and its end is met by the next write.
    stdin.on("error", () => undefined);
    stdin.resume();
    const isOpen = new Promise<boolean>((resolve) => {
      stdin.once("connect", () => resolve(true));
      stdin.once("close", () => resolve(false));
    });
    if ((await within(isOpen, timeoutMs)) !== true || path !== this.#settings.stdinPath || !this.#connected) {
      stdin.destroy();
      return undefined;
    }
    this.#closeStdin();
    this.#stdin = stdin;
    return stdin;
  }

  #closeStdin(): void {
    this.#stdin?.destroy();
    this.#stdin = undefined;
  }

  /** There is no program of ours to pause. */
  async handleControl(): Promise<WorkerMessage[]> {
    return [];
  }

  async getSnapshot(): Promise<WorkerMessage> {
    return this.#snapshot();
  }

  #snapshot(): WorkerMessage {
    const screen = this.#emulator.ansiScreen();
    return {
      type: "snapshot",
      screen,
      cursor: this.#emulator.getSnapshot().cursor,
      ...this.#size,
      // Says whether it changed, and secures nothing.
      screen_hash: createHash("md5").update(screen).digest("hex"),
      cursor_at_end: true,
      has_trailing_space: false,
      prompt_detected: null,
      ts: Date.now() / 1000,
    };
  }

  async setMode(mode: string): Promise<WorkerMessage[]> {
    return [{ type: "worker_hello", input_mode: mode }];
  }

  async clear(): Promise<WorkerMessage[]> {
    this.#bufferLength = 0;
    this.#pending = "";
    this.#redraw = "";
    this.#scrollback = [];
    this.#draw("");
    return [{ type: "term", data: "" }];
  }

  async getAnalysis(): Promise<string> {
    const recent = this.#connects.at(-1);
    return (
      `CaptureConnector socket=${pyRepr(this.#settings.socketPath)} connected=${pyBool(this.#connected)} ` +
      `buffer_len=${this.#bufferLength} stdin_keystrokes=${this.#keystrokes} ` +
      `outbound_connections=${this.#connects.length} shim[${this.#stats || "no report yet"}]` +
      (recent === undefined ? "" : ` recent_connect=${pyRepr(recent)}`)
    );
  }
}
