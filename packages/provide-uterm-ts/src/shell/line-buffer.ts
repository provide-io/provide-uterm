//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Keystrokes, made into lines.
 *
 * Port of `provide.uterm.shell._repl`. A line grows at its end only: what moves
 * a cursor is taken in and does nothing.
 */

/** What xterm.js sends for Ctrl+C and Ctrl+D. Each is a line of its own, too. */
export const CTRL_C = "\x03";
const CTRL_D = "\x04";

/** The longest line. What is typed beyond it is not taken, and not echoed. */
export const MAX_LINE = 4096;

/** A sequence that a key such as an arrow sends, as far as it has come. */
const ESCAPE = /\x1b(?:\[[\0-?]*[@-~]?|O.?)?/suy;

/** Collects what is typed. */
export class LineBuffer {
  #line: string[] = [];
  #echo = "";
  #completed: string[] = [];

  /** Take what was typed. */
  feed(data: string): void {
    let at = 0;
    while (at < data.length) {
      ESCAPE.lastIndex = at;
      const key = ESCAPE.exec(data);
      if (key !== null) {
        at += key[0].length;
        continue;
      }
      if (data.startsWith("\r\n", at)) {
        at += 1;
      }
      const character = String.fromCodePoint(data.codePointAt(at) as number);
      this.#type(character);
      at += character.length;
    }
  }

  #type(character: string): void {
    if (character === "\r" || character === "\n") {
      this.#complete(this.currentLine(), "\r\n");
    } else if (character === CTRL_C) {
      this.#complete(CTRL_C, "^C\r\n");
    } else if (character === CTRL_D) {
      this.#complete(this.currentLine() || CTRL_D, "\r\n");
    } else if (character === "\x7f" || character === "\b") {
      if (this.#line.pop() !== undefined) {
        this.#echo += "\b \b";
      }
    } else if ((character >= " " || character === "\t") && this.#line.length < MAX_LINE) {
      this.#line.push(character);
      this.#echo += character;
    }
  }

  #complete(line: string, echo: string): void {
    this.#completed.push(line);
    this.#line = [];
    this.#echo += echo;
  }

  /** What to show of what was typed since the last time. */
  takeEcho(): string {
    const echo = this.#echo;
    this.#echo = "";
    return echo;
  }

  /** The lines that are complete. */
  takeCompleted(): string[] {
    const lines = this.#completed;
    this.#completed = [];
    return lines;
  }

  /** The line that is not. */
  currentLine(): string {
    return this.#line.join("");
  }

  /** Forget the line that is not complete. */
  clear(): void {
    this.#line = [];
    this.#echo = "";
  }
}
