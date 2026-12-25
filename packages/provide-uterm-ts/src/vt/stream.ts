//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The escape-sequence parser.
 *
 * Port of the observable behaviour of `pyte.Stream`. The parser is a resumable
 * state machine: a sequence split across two `feed` calls is reassembled, which
 * matters because a WebSocket frame boundary can land anywhere.
 *
 * An unrecognised sequence is consumed and discarded rather than printed. A
 * terminal that printed the bytes of a sequence it did not implement would
 * corrupt the screen far worse than ignoring it.
 */

import { MAX_CSI_PARAM, MAX_CSI_PARAMS } from "./limits.ts";
import type { Screen } from "./screen.ts";

/**
 * Parser states. A union of literals rather than an enum, because an enum is
 * not erasable syntax and this package compiles under `erasableSyntaxOnly`.
 */
type State = "ground" | "escape" | "charset" | "csi" | "sharp" | "skip-one" | "osc-code" | "osc" | "osc-escape";

/** Control characters handled directly in the ground state. */
const BEL = "\x07";
const BS = "\x08";
const HT = "\x09";
const LF = "\x0a";
const VT = "\x0b";
const FF = "\x0c";
const CR = "\x0d";
const SO = "\x0e";
const SI = "\x0f";
const CAN = "\x18";
const SUB = "\x1a";
const ESC = "\x1b";
const NUL = "\x00";
const DEL = "\x7f";
/** The 8-bit introducers of a CSI and an OSC, and the 8-bit string terminator. */
const CSI_C1 = "\x9b";
const ST_C1 = "\x9c";
const OSC_C1 = "\x9d";

/**
 * What ends a run of text: every control the ground state acts on, and the
 * ones it ignores. Anything else is drawn, a control with no handler too.
 */
const SPECIAL: ReadonlySet<string> = new Set([BEL, BS, HT, LF, VT, FF, CR, SO, SI, ESC, NUL, DEL, CSI_C1, OSC_C1]);

/** The final bytes the reference has a private (`?`) form of. */
const PRIVATE_FINALS: ReadonlySet<string> = new Set("JKchl");

/** Construction options for {@link Stream}. */
export interface StreamOptions {
  /**
   * Honour `ESC ( 0` / `ESC ) 0` (and `ESC ( B`, `ESC ( U` for IBM codepage
   * 437 and `ESC ( V`, into either slot) and SO/SI, so DEC special graphics
   * draw as line-drawing characters, as pyte does with `use_utf8` off and as
   * xterm does. Off by default, which keeps the reference's UTF-8 mode: the
   * designation is consumed but not interpreted, and SO/SI are ignored. A
   * UTF-8 emulator turns it on; a CP437 one leaves it off, so a stray SO in
   * BBS art never starts drawing lines.
   */
  decGraphics?: boolean;
}

/** Feeds terminal output into a {@link Screen}. */
export class Stream {
  readonly #screen: Screen;
  readonly #decGraphics: boolean;
  #state: State = "ground";
  /** The current control sequence's parameters, as they are completed. */
  #params: number[] = [];
  /** The parameter being read, its value so far. An empty one is zero. */
  #param = 0;
  /** Whether the sequence holds the `?` of a private one. */
  #private = false;
  /** The slot an `ESC (` or `ESC )` designates into, awaiting its code. */
  #charsetSlot: "(" | ")" = "(";
  /**
   * Whether the current run of text met a character with no width. The
   * reference draws each run of text in one call and stops at such a
   * character, so the rest of the run is dropped; a run ends at any control,
   * any sequence, and the end of a `feed`.
   */
  #runStopped = false;

  constructor(screen: Screen, options: StreamOptions = {}) {
    this.#screen = screen;
    this.#decGraphics = options.decGraphics ?? false;
  }

  /** Feed a chunk of terminal output, resuming any sequence in progress. */
  feed(data: string): void {
    this.#runStopped = false;
    for (const char of data) {
      this.#consume(char);
    }
  }

  /** Route one character according to the current state. */
  #consume(char: string): void {
    if (this.#state !== "ground" || SPECIAL.has(char)) {
      this.#runStopped = false;
    }
    if (this.#state === "escape") {
      this.#consumeEscape(char);
      return;
    }
    if (this.#state === "charset") {
      this.#state = "ground";
      // Off, the code is still consumed, as the reference consumes it: the
      // designation is not interpreted, and the code is not text either.
      if (this.#decGraphics) {
        this.#screen.defineCharset(char, this.#charsetSlot);
      }
      return;
    }
    if (this.#state === "csi") {
      this.#consumeCsi(char);
      return;
    }
    if (this.#state === "sharp" || this.#state === "skip-one") {
      if (this.#state === "sharp" && char === "8") {
        this.#screen.alignmentDisplay();
      }
      this.#state = "ground";
      return;
    }
    if (this.#state !== "ground") {
      // Every state left is one of the three an OSC string passes through.
      this.#consumeOsc(char);
      return;
    }
    this.#consumeGround(char);
  }

  /** Handle a character outside any escape sequence. */
  #consumeGround(char: string): void {
    switch (char) {
      case ESC:
        this.#state = "escape";
        return;
      case CSI_C1:
        this.#startCsi();
        return;
      case OSC_C1:
        this.#state = "osc-code";
        return;
      case CR:
        this.#screen.carriageReturn();
        return;
      case LF:
      case VT:
      case FF:
        this.#screen.linefeed();
        return;
      case BS:
        this.#screen.backspace();
        return;
      case HT:
        this.#screen.tab();
        return;
      case BEL:
        return;
      case NUL:
      case DEL:
        // Explicitly ignored, matching the Go port.
        return;
      // Off, SO and SI are ignored rather than drawn, as the reference
      // ignores them in UTF-8 mode: they are shifts it chooses not to make,
      // not controls it has no handler for.
      case SO:
        if (this.#decGraphics) {
          this.#screen.shiftOut();
        }
        return;
      case SI:
        if (this.#decGraphics) {
          this.#screen.shiftIn();
        }
        return;
      default:
        break;
    }
    // Text, or a control with no handler, which is part of the run of text it
    // arrived in. Such a control has no width, so the screen does not draw it,
    // and the rest of its run is dropped, as the reference and the Go and C#
    // ports drop it. See the stall_divergences section of the vt corpus.
    if (!this.#runStopped && !this.#screen.draw(char)) {
      this.#runStopped = true;
    }
  }

  /** Handle the character after an ESC. */
  #consumeEscape(char: string): void {
    if (char === "[") {
      this.#startCsi();
      return;
    }
    if (char === "]") {
      this.#state = "osc-code";
      return;
    }
    if (char === "(" || char === ")") {
      this.#state = "charset";
      this.#charsetSlot = char;
      return;
    }
    if (char === "#" || char === "%") {
      // Both take one more character. `ESC % G`, which selects UTF-8, has no
      // effect in the reference, and of the first only `ESC # 8` has.
      this.#state = char === "#" ? "sharp" : "skip-one";
      return;
    }
    this.#state = "ground";
    switch (char) {
      case "c":
        // RIS, a full reset. It applies whether or not `decGraphics` is on.
        this.#screen.reset();
        return;
      case "7":
        this.#screen.saveCursor();
        return;
      case "8":
        this.#screen.restoreCursor();
        return;
      case "D":
        this.#screen.index();
        return;
      case "E":
        // NEL is a line feed in the reference: it returns to column zero only
        // in new line mode.
        this.#screen.linefeed();
        return;
      case "H":
        this.#screen.setTabStop();
        return;
      case "M":
        this.#screen.reverseIndex();
        return;
      default:
        // Every other two-character escape is consumed without effect.
        return;
    }
  }

  /** Begin a control sequence with nothing collected. */
  #startCsi(): void {
    this.#state = "csi";
    this.#params = [];
    this.#param = 0;
    this.#private = false;
  }

  /** Complete the current parameter; past the cap it is dropped. */
  #pushParam(): void {
    if (this.#params.length < MAX_CSI_PARAMS) {
      this.#params.push(this.#param);
    }
    this.#param = 0;
  }

  /**
   * Accumulate a CSI sequence until its final byte arrives.
   *
   * What the reference does not recognise inside a sequence is a final byte
   * with no handler, and the character after it is ordinary text, so
   * `ESC [ 1 ! b` prints a `b`.
   */
  #consumeCsi(char: string): void {
    if (char >= "0" && char <= "9") {
      // Clamped as it is read, so a parameter of any length is one number.
      this.#param = Math.min(this.#param * 10 + Number(char), MAX_CSI_PARAM);
      return;
    }
    switch (char) {
      case ";":
        this.#pushParam();
        return;
      case "?":
        this.#private = true;
        return;
      case " ":
      case ">":
        // Skipped: `ESC [ 1 SP q` is `q` with a 1.
        return;
      case BEL:
      case BS:
      case HT:
      case LF:
      case VT:
      case FF:
      case CR:
        // Acted on at once, and the sequence goes on.
        this.#consumeGround(char);
        return;
      case CAN:
      case SUB:
        // The sequence is abandoned, and what follows is text.
        this.#state = "ground";
        this.#screen.draw(char);
        return;
      case "$":
        // The reference skips the character after it and gives up.
        this.#state = "skip-one";
        return;
      default:
        this.#state = "ground";
        this.#dispatchCsi(char);
    }
  }

  /**
   * Swallow an OSC string up to its terminator: BEL, ST (`ESC \`) or the
   * 8-bit ST. The first character is the command code, whatever it is; `R`
   * and `P` (the palette) end the sequence there, as the reference has no
   * string for them. An ESC followed by anything but `\` is part of the
   * string, not the start of a sequence.
   */
  #consumeOsc(char: string): void {
    if (this.#state === "osc-code") {
      this.#state = char === "R" || char === "P" ? "ground" : "osc";
      return;
    }
    if (this.#state === "osc-escape") {
      this.#state = char === "\\" ? "ground" : "osc";
      return;
    }
    if (char === BEL || char === ST_C1) {
      this.#state = "ground";
    } else if (char === ESC) {
      this.#state = "osc-escape";
    }
  }

  /** Complete the parameters and apply the sequence. */
  #dispatchCsi(final: string): void {
    const isPrivate = this.#private;
    if (isPrivate && !PRIVATE_FINALS.has(final)) {
      // `ESC [ ? 4 m` asks a question; it does not underline.
      return;
    }
    this.#pushParam();
    const params = this.#params;
    const first = params[0] as number;
    const screen = this.#screen;

    switch (final) {
      case "A":
        screen.cursorUp(first);
        return;
      case "B":
      case "e":
        screen.cursorDown(first);
        return;
      case "E":
        screen.cursorDown1(first);
        return;
      case "F":
        screen.cursorUp1(first);
        return;
      case "C":
      case "a":
        screen.cursorForward(first);
        return;
      case "D":
        screen.cursorBack(first);
        return;
      case "H":
      case "f":
        screen.cursorPosition(params[0], params[1]);
        return;
      case "G":
      case "'":
        // HPA is ESC [ n ' in the reference, and its ESC [ n ` has no handler.
        screen.cursorToColumn(first);
        return;
      case "d":
        screen.cursorToLine(first);
        return;
      case "J":
        screen.eraseInDisplay(first);
        return;
      case "K":
        screen.eraseInLine(first);
        return;
      case "X":
        screen.eraseCharacters(first);
        return;
      case "L":
        screen.insertLines(first);
        return;
      case "M":
        screen.deleteLines(first);
        return;
      case "@":
        screen.insertCharacters(first);
        return;
      case "P":
        screen.deleteCharacters(first);
        return;
      case "m":
        screen.selectGraphicRendition(params);
        return;
      case "h":
        for (const mode of params) {
          screen.setMode(mode, isPrivate);
        }
        return;
      case "l":
        for (const mode of params) {
          screen.resetMode(mode, isPrivate);
        }
        return;
      case "g":
        screen.clearTabStop(first);
        return;
      case "r":
        screen.setMargins(params[0], params[1]);
        return;
      default:
        // An unimplemented final byte is consumed without effect.
        return;
    }
  }
}
