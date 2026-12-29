//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The bounded terminal screen model.
 *
 * Port of the observable behaviour of `pyte.Screen`. Only the visible
 * viewport is retained: scrolling overwrites rather than buffering, so there
 * is no off-screen scrollback at this layer and every operation is bounded by
 * `cols * rows`.
 *
 * The buffer is sparse. A cell that has never been written is absent, and
 * `display` renders it as a blank, which is what keeps a fresh screen cheap
 * and makes the golden corpus record only the cells that actually moved.
 *
 * Absence shows, as it does in the reference: a deleted line is only replaced
 * by a row that is there, and erasing the display only restyles the cells that
 * are. Reading a row creates it, the reference's buffer being a `defaultdict`.
 */

import { pyRstrip } from "../pycompat/index.ts";
import { type Char, defaultChar, isDefaultChar } from "./char.ts";
import { CHARSET_CODES, type Charsets, initialCharsets, translate } from "./charsets.ts";
import { clamp, joinMark, MAX_SAVEPOINTS, pushCapped } from "./limits.ts";
import { applyRendition } from "./rendition.ts";
import { rowText } from "./row-text.ts";
import { TabStops } from "./tab-stops.ts";
import { charWidth, isCombining } from "./width.ts";

/** Each mode that shows the alternate screen. */
const ALT_SCREEN_MODES: ReadonlySet<number> = new Set([47, 1047, 1049]);

/** The cursor: a position, a visibility flag, and the pending attributes. */
export interface Cursor {
  x: number;
  y: number;
  hidden: boolean;
  attrs: Char;
}

/** The inclusive rows of a scrolling region. */
interface Margins {
  top: number;
  bottom: number;
}

/**
 * What DECSC pushes: the cursor (pen and visibility with it), the character
 * sets, and whether origin mode and autowrap were on.
 */
interface Savepoint {
  cursor: Cursor;
  charsets: Charsets;
  origin: boolean;
  wrap: boolean;
}

/** A copy of `cursor` that shares nothing with it, its pen included. */
function copyCursor(cursor: Cursor): Cursor {
  return { ...cursor, attrs: { ...cursor.attrs } };
}

/** A bounded VT/ANSI screen. */
export class Screen {
  cols: number;
  rows: number;
  /** Sparse row-major buffer: row index to column index to cell. */
  readonly #buffer = new Map<number, Map<number, Char>>();
  cursor: Cursor;
  /** DECSC pushes onto this and DECRC pops it, as in the reference. */
  readonly #savepoints: Savepoint[] = [];
  /**
   * The scrolling region, or `null` for none. A region that covers the whole
   * screen is not none: origin mode refuses a row outside it, where with no
   * region the row is clamped.
   */
  #margins: Margins | null = null;
  #tabStops: TabStops;
  /** Insert Replacement Mode: printing shifts the rest of the line right. */
  #insertMode = false;
  /** DECAWM: printing past the last column wraps to the next row. */
  #autowrap = true;
  /** DECOM: row addresses count from the top of the scrolling region. */
  #originMode = false;
  /** LNM: a line feed also returns the cursor to column zero. */
  #newLineMode = false;
  /** The alternate-screen modes that are on. */
  readonly #altModes = new Set<number>();
  /** Handed each row of the main screen, as plain text, that scrolls off its top. */
  scrolledOff: ((row: string) => void) | undefined;
  /**
   * Character sets. Only a stream with `decGraphics` on ever changes them, so
   * every other screen draws its text untranslated.
   */
  #charsets: Charsets = initialCharsets();
  /**
   * Whether the stream has designated a set. G1 powers on as DEC graphics, so
   * a program that designated it so itself leaves the same sets as one that
   * never touched G1, and only the first needs a joining viewer told.
   */
  #charsetsDesignated = false;

  constructor(cols: number, rows: number) {
    this.cols = cols;
    this.rows = rows;
    this.#tabStops = new TabStops(cols);
    this.cursor = { x: 0, y: 0, hidden: false, attrs: defaultChar() };
  }

  /** Each row rendered as text: see {@link rowText}. */
  get display(): string[] {
    return Array.from({ length: this.rows }, (_, y) => rowText(this.#row(y), this.cols));
  }

  /** The scrolling region, as inclusive row indices: the whole screen if none. */
  get margins(): Margins {
    return { top: this.#top, bottom: this.#bottom };
  }

  /**
   * The region's top and bottom rows, the screen's with no region. Read on
   * every line feed and cursor move, so unlike `margins` they build nothing.
   */
  get #top(): number {
    return this.#margins === null ? 0 : this.#margins.top;
  }

  get #bottom(): number {
    return this.#margins === null ? this.rows - 1 : this.#margins.bottom;
  }

  /** Whether Insert Replacement Mode is on. */
  get insertMode(): boolean {
    return this.#insertMode;
  }

  /** Whether autowrap (DECAWM) is on. */
  get autowrap(): boolean {
    return this.#autowrap;
  }

  /** Whether origin mode (DECOM) is on. */
  get originMode(): boolean {
    return this.#originMode;
  }

  /** Whether new line mode (LNM) is on. */
  get newLineMode(): boolean {
    return this.#newLineMode;
  }

  /** The G0 and G1 sets and whether G1 is shifted in, as a copy. */
  get charsets(): Charsets {
    return { ...this.#charsets };
  }

  /** Whether the stream has designated a character set since the last reset. */
  get charsetsDesignated(): boolean {
    return this.#charsetsDesignated;
  }

  /** The cell at `(y, x)`, or `undefined` when it was never written. */
  peek(y: number, x: number): Char | undefined {
    return this.#buffer.get(y)?.get(x);
  }

  /** {@link peek}, but a read that leaves the row there, like `display`. */
  read(y: number, x: number): Char | undefined {
    return this.#row(y).get(x);
  }

  /** Whether `char` is indistinguishable from a blank default cell. */
  isDefaultChar(char: Char): boolean {
    return isDefaultChar(char);
  }

  /** Row `y`, which is there from now on. */
  #row(y: number): Map<number, Char> {
    let row = this.#buffer.get(y);
    if (row === undefined) {
      row = new Map<number, Char>();
      this.#buffer.set(y, row);
    }
    return row;
  }

  /** The current attributes as a fresh cell carrying `data`. */
  #styled(data: string): Char {
    return { ...this.cursor.attrs, data };
  }

  // ── Printing ────────────────────────────────────────────────────────────

  /**
   * Print one character at the cursor, in the cells its width takes.
   *
   * Wrapping is deferred: the cursor is allowed to rest one past the last
   * column, and the wrap happens on the *next* print. That is why a screen
   * filled to exactly its width reports a cursor at `cols` rather than
   * having already moved to the next row. With autowrap off there is no
   * wrap: the character overwrites the end of the row instead. A wide
   * character in the last column is drawn there, its second cell clipped.
   *
   * A wide character leaves its second cell holding the empty string. A
   * combining mark takes no cell: it joins the cell before the cursor, or the
   * last cell of the row above at column zero, composed (NFC).
   *
   * Returns whether the character was drawn. One with no cell and nothing to
   * combine with in the reference's terms (a control, a zero width space) is
   * not, though a deferred wrap still happens first, as in the reference;
   * the stream then drops the rest of the run of text it came in.
   */
  draw(data: string): boolean {
    const charset = this.#charsets.shifted ? this.#charsets.g1 : this.#charsets.g0;
    const shown = translate(charset, data);
    const width = charWidth(shown);
    if (this.cursor.x === this.cols) {
      if (this.#autowrap) {
        this.carriageReturn();
        this.linefeed();
      } else if (width > 0) {
        this.cursor.x -= width;
      }
    }
    const row = this.#row(this.cursor.y);
    if (width < 0 || (width === 0 && !isCombining(shown))) {
      return false;
    }
    if (width === 0) {
      this.#combine(shown);
      return true;
    }
    if (this.#insertMode) {
      this.insertCharacters(width);
    }
    row.set(this.cursor.x, this.#styled(shown));
    if (width === 2 && this.cursor.x + 1 < this.cols) {
      row.set(this.cursor.x + 1, this.#styled(""));
    }
    this.cursor.x = Math.min(this.cursor.x + width, this.cols);
    return true;
  }

  /**
   * Join a combining mark to the cell before the cursor, or at column zero to
   * the last cell of the row above. At the top left there is no such cell and
   * the mark is dropped, though it still counts as drawn. So is one that would
   * take the cell past its cap.
   */
  #combine(mark: string): void {
    const [y, x] = this.cursor.x > 0 ? [this.cursor.y, this.cursor.x - 1] : [this.cursor.y - 1, this.cols - 1];
    if (y >= 0) {
      const last = this.read(y, x) ?? defaultChar();
      this.#row(y).set(x, { ...last, data: joinMark(last.data, mark) });
    }
  }

  // ── Character sets ──────────────────────────────────────────────────────

  /**
   * Designate `code` into G0 (`slot` is `(`) or G1 (`)`). Only `B` (ASCII),
   * `0` (DEC special graphics), `U` (IBM codepage 437) and `V` (VAX42) are
   * known; any other code is ignored.
   */
  defineCharset(code: string, slot: "(" | ")"): void {
    this.#charsetsDesignated = true;
    const charset = CHARSET_CODES.get(code);
    if (charset === undefined) {
      return;
    }
    if (slot === "(") {
      this.#charsets.g0 = charset;
    } else {
      this.#charsets.g1 = charset;
    }
  }

  /** SO: draw from G1. */
  shiftOut(): void {
    this.#charsets.shifted = true;
  }

  /** SI: draw from G0. */
  shiftIn(): void {
    this.#charsets.shifted = false;
  }

  // ── Cursor movement ─────────────────────────────────────────────────────

  /** Move the cursor to column zero. */
  carriageReturn(): void {
    this.cursor.x = 0;
  }

  /** Index, then return to column zero as well when new line mode is on. */
  linefeed(): void {
    this.index();
    if (this.#newLineMode) {
      this.carriageReturn();
    }
  }

  /**
   * Move down one row, scrolling the region when at its bottom margin.
   * Anywhere else this is a cursor down, so a cursor below the region is
   * moved up onto its bottom margin, as in the reference.
   *
   * A region that starts at the top row loses that row, and it is handed to
   * {@link scrolledOff}: one lower down scrolls rows that are still there, and
   * the alternate screen keeps no history in any terminal.
   */
  index(): void {
    if (this.cursor.y === this.#bottom) {
      if (this.scrolledOff !== undefined && this.#top === 0 && this.#altModes.size === 0) {
        this.scrolledOff(pyRstrip(rowText(this.#row(0), this.cols)));
      }
      this.#scrollUp();
      return;
    }
    this.cursorDown(1);
  }

  /** Move up one row, scrolling the region when at its top margin. */
  reverseIndex(): void {
    if (this.cursor.y === this.#top) {
      this.#scrollDown();
      return;
    }
    this.cursorUp(1);
  }

  /** Move back one column, stopping at column zero. */
  backspace(): void {
    this.cursorBack(1);
  }

  /**
   * Advance to the next tab stop, or to the last column when there is none.
   * A stop set beyond the last column is still a stop, as in the reference.
   */
  tab(): void {
    this.cursor.x = this.#tabStops.after(this.cursor.x) ?? this.cols - 1;
  }

  /** HTS: set a tab stop at the cursor's column. */
  setTabStop(): void {
    this.#tabStops.set(this.cursor.x);
  }

  /** TBC: `how` 0 clears the stop at the cursor, 3 clears every stop. */
  clearTabStop(how: number): void {
    if (how === 0) {
      this.#tabStops.clear(this.cursor.x);
    } else if (how === 3) {
      this.#tabStops.clearAll();
    }
  }

  /** Keep the cursor within the columns. */
  #ensureHBounds(): void {
    this.cursor.x = clamp(this.cursor.x, 0, this.cols - 1);
  }

  /**
   * Keep the cursor within the rows: within the scrolling region instead
   * when `useMargins` is set or origin mode is on, and there is a region.
   */
  #ensureVBounds(useMargins = false): void {
    const bounded = (useMargins || this.#originMode) && this.#margins !== null;
    const { top, bottom } = bounded ? (this.#margins as Margins) : { top: 0, bottom: this.rows - 1 };
    this.cursor.y = clamp(this.cursor.y, top, bottom);
  }

  /**
   * Move up `count` rows, stopping at the top margin. A cursor above the
   * region is therefore moved down onto that margin, as in the reference.
   */
  cursorUp(count: number): void {
    this.cursor.y = Math.max(this.cursor.y - Math.max(count, 1), this.#top);
  }

  /** Move down `count` rows, stopping at the bottom margin (see cursorUp). */
  cursorDown(count: number): void {
    this.cursor.y = Math.min(this.cursor.y + Math.max(count, 1), this.#bottom);
  }

  /** CPL: move up `count` rows to column zero. */
  cursorUp1(count: number): void {
    this.cursorUp(count);
    this.carriageReturn();
  }

  /** CNL: move down `count` rows to column zero. */
  cursorDown1(count: number): void {
    this.cursorDown(count);
    this.carriageReturn();
  }

  /** Move the cursor right by `count` columns and clamp it to the screen. */
  cursorForward(count: number): void {
    this.cursor.x += Math.max(count, 1);
    this.#ensureHBounds();
  }

  /** Move the cursor left by `count` columns and clamp it to the screen. */
  cursorBack(count: number): void {
    // A pending wrap is resolved before moving, so a cursor resting past the
    // last column steps back from the last column rather than from beyond it.
    if (this.cursor.x === this.cols) {
      this.cursor.x -= 1;
    }
    this.cursor.x -= Math.max(count, 1);
    this.#ensureHBounds();
  }

  /**
   * Move the cursor to a one-based row and column. In origin mode with a
   * region the row counts from the region's top, and a row outside the
   * region leaves the cursor where it is.
   */
  cursorPosition(row = 1, column = 1): void {
    let y = Math.max(row, 1) - 1;
    if (this.#margins !== null && this.#originMode) {
      y += this.#margins.top;
      if (y < this.#margins.top || y > this.#margins.bottom) {
        return;
      }
    }
    this.cursor.x = Math.max(column, 1) - 1;
    this.cursor.y = y;
    this.#ensureHBounds();
    this.#ensureVBounds();
  }

  /** Move the cursor to a one-based column on the current row. */
  cursorToColumn(column: number): void {
    this.cursor.x = Math.max(column, 1) - 1;
    this.#ensureHBounds();
  }

  /**
   * Move the cursor to a one-based row in the current column, counted from
   * the region's top in origin mode. With no region there is no offset: the
   * reference asserts a region exists there, and the Go and C# ports, like
   * this one, take the screen's top instead.
   */
  cursorToLine(row: number): void {
    this.cursor.y = Math.max(row, 1) - 1;
    if (this.#originMode) {
      this.cursor.y += this.#top;
    }
    this.#ensureVBounds();
  }

  /** DECSC: push the cursor, its pen, the character sets and two modes. */
  saveCursor(): void {
    const savepoint = {
      cursor: copyCursor(this.cursor),
      charsets: { ...this.#charsets },
      origin: this.#originMode,
      wrap: this.#autowrap,
    };
    pushCapped(this.#savepoints, savepoint, MAX_SAVEPOINTS);
  }

  /**
   * DECRC: pop the last savepoint. Origin mode and autowrap are turned back
   * on if they were on, never off, and the cursor is kept within the region.
   * With nothing saved, origin mode goes off and the cursor goes home (the
   * character sets then stay as they are).
   */
  restoreCursor(): void {
    const savepoint = this.#savepoints.pop();
    if (savepoint === undefined) {
      this.resetMode(6, true);
      this.cursorPosition();
      return;
    }
    this.#charsets = { ...savepoint.charsets };
    if (savepoint.origin) {
      this.setMode(6, true);
    }
    if (savepoint.wrap) {
      this.setMode(7, true);
    }
    this.cursor = copyCursor(savepoint.cursor);
    this.#ensureHBounds();
    this.#ensureVBounds(true);
  }

  // ── Scrolling ───────────────────────────────────────────────────────────

  /** Shift the scrolling region up one row, blanking the bottom margin. */
  #scrollUp(): void {
    const bottom = this.#bottom;
    for (let y = this.#top; y < bottom; y += 1) {
      this.#buffer.set(y, this.#row(y + 1));
    }
    this.#buffer.delete(bottom);
  }

  /** Shift the scrolling region down one row, blanking the top margin. */
  #scrollDown(): void {
    const top = this.#top;
    for (let y = this.#bottom; y > top; y -= 1) {
      this.#buffer.set(y, this.#row(y - 1));
    }
    this.#buffer.delete(top);
  }

  /**
   * DECSTBM: set the scrolling region from one-based rows, then home. An
   * absent `bottom` keeps the current one. No rows at all, or a lone zero,
   * removes the region and leaves the cursor where it is.
   */
  setMargins(top?: number, bottom?: number): void {
    if ((top === undefined || top === 0) && bottom === undefined) {
      this.#margins = null;
      return;
    }
    const current = this.margins;
    const first = top === undefined ? current.top : clamp(top - 1, 0, this.rows - 1);
    const last = bottom === undefined ? current.bottom : clamp(bottom - 1, 0, this.rows - 1);
    // A region needs at least two rows; anything narrower is ignored, which
    // keeps a malformed request from wedging the screen.
    if (last - first < 1) {
      return;
    }
    this.#margins = { top: first, bottom: last };
    this.cursorPosition();
  }

  // ── Erasing ─────────────────────────────────────────────────────────────

  /** Blank the cells in `[from, to)` of row `y`. */
  #blankRange(y: number, from: number, to: number): void {
    const row = this.#row(y);
    for (let x = from; x < to; x += 1) {
      row.set(x, this.#styled(" "));
    }
  }

  /**
   * Erase within the current line.
   *
   * `how` is 0 to the end of the line, 1 from its start to the cursor
   * inclusive, and 2 the whole line. Any other erases nothing.
   */
  eraseInLine(how: number): void {
    if (how <= 2) {
      this.#blankRange(this.cursor.y, how === 0 ? this.cursor.x : 0, how === 1 ? this.cursor.x + 1 : this.cols);
    }
  }

  /**
   * Erase within the screen.
   *
   * `how` is 0 to the end of the screen, 1 from its start to the cursor, and
   * 2 or 3 the whole screen. Any other erases nothing. On the cursor's own
   * row every erased cell takes the pen; on the others only the cells that
   * were written do, and the rest stay in the default style.
   */
  eraseInDisplay(how: number): void {
    if (how > 3) {
      return;
    }
    const last = how === 1 ? this.cursor.y : this.rows;
    for (let y = how === 0 ? this.cursor.y + 1 : 0; y < last; y += 1) {
      const row = this.#row(y);
      for (const x of row.keys()) {
        row.set(x, this.#styled(" "));
      }
    }
    if (how < 2) {
      this.eraseInLine(how);
    }
  }

  /** Fill every cell with an `E`, in the style it has (DECALN). */
  alignmentDisplay(): void {
    for (let i = 0; i < this.rows * this.cols; i += 1) {
      const [y, x] = [Math.floor(i / this.cols), i % this.cols];
      this.#row(y).set(x, { ...(this.peek(y, x) ?? defaultChar()), data: "E" });
    }
  }

  /** Blank `count` cells from the cursor without shifting the rest. */
  eraseCharacters(count: number): void {
    const span = Math.max(count, 1);
    this.#blankRange(this.cursor.y, this.cursor.x, Math.min(this.cursor.x + span, this.cols));
  }

  // ── Insert and delete ───────────────────────────────────────────────────

  /** Insert `count` blank rows at the cursor, within the scrolling region. */
  insertLines(count: number): void {
    const bottom = this.#bottom;
    if (this.cursor.y < this.#top || this.cursor.y > bottom) {
      return;
    }
    const span = Math.max(count, 1);
    for (let y = bottom; y >= this.cursor.y; y -= 1) {
      const row = this.#buffer.get(y);
      if (row !== undefined && y + span <= bottom) {
        this.#buffer.set(y + span, row);
      }
      this.#buffer.delete(y);
    }
    this.cursor.x = 0;
  }

  /**
   * Delete `count` rows at the cursor, within the scrolling region. A row
   * whose replacement is not there keeps its text, as in the reference.
   */
  deleteLines(count: number): void {
    const bottom = this.#bottom;
    if (this.cursor.y < this.#top || this.cursor.y > bottom) {
      return;
    }
    const span = Math.max(count, 1);
    for (let y = this.cursor.y; y <= bottom; y += 1) {
      const source = this.#buffer.get(y + span);
      if (y + span > bottom) {
        this.#buffer.delete(y);
      } else if (source !== undefined) {
        this.#buffer.delete(y + span);
        this.#buffer.set(y, source);
      }
    }
    this.cursor.x = 0;
  }

  /**
   * Insert `count` blanks at the cursor, shifting the rest of the row right.
   * The blanks have the default style and not the pen's. A cell pushed to one
   * past the last column is kept there unseen, as the reference keeps it, and
   * a deletion can bring it back.
   */
  insertCharacters(count: number): void {
    const span = Math.max(count, 1);
    const row = this.#row(this.cursor.y);
    for (let x = this.cols; x >= this.cursor.x; x -= 1) {
      if (x + span <= this.cols) {
        row.set(x + span, row.get(x) ?? defaultChar());
      }
      row.delete(x);
    }
  }

  /**
   * Delete `count` cells at the cursor, shifting the rest of the row left. As
   * with an insertion, the blanks this leaves have the default style.
   */
  deleteCharacters(count: number): void {
    const span = Math.max(count, 1);
    const row = this.#row(this.cursor.y);
    for (let x = this.cursor.x; x < this.cols; x += 1) {
      if (x + span <= this.cols) {
        row.set(x, row.get(x + span) ?? defaultChar());
        row.delete(x + span);
      } else {
        row.delete(x);
      }
    }
  }

  // ── Lifecycle ───────────────────────────────────────────────────────────

  /**
   * Return the screen to its initial state, keeping its dimensions. RIS
   * (`ESC c`) is this.
   *
   * A cursor saved with DECSC survives, with the sets saved beside it, so a
   * DECRC after the reset still restores it. That is the reference's reset,
   * and the Go and C# ports': it clears the screen, not the savepoints.
   */
  reset(): void {
    this.#buffer.clear();
    this.#charsets = initialCharsets();
    this.#charsetsDesignated = false;
    this.#margins = null;
    this.#tabStops = new TabStops(this.cols);
    this.#insertMode = false;
    this.#autowrap = true;
    this.#originMode = false;
    this.#newLineMode = false;
    this.#altModes.clear();
    this.cursor = { x: 0, y: 0, hidden: false, attrs: defaultChar() };
  }

  /**
   * Resize the screen.
   *
   * Rows are taken from the bottom when shrinking, so the newest output
   * survives and the oldest scrolls away, and blank rows are added at the
   * bottom when growing. Columns are clipped rather than reflowed. Shrinking
   * is a DECSC, a deletion of the first rows and a DECRC, so it is subject to
   * the scrolling region, as in the reference.
   *
   * The cursor is deliberately not clamped, matching the reference: a shrink
   * can leave it beyond the last row until the next absolute move. The tab
   * stops are kept as they were, as the reference keeps them, so a wider
   * screen has none past the old width. The same size again changes nothing,
   * not even the scrolling region.
   */
  resize(rows: number, cols: number): void {
    if (rows === this.rows && cols === this.cols) {
      return;
    }
    if (rows < this.rows) {
      this.saveCursor();
      this.cursorPosition();
      this.deleteLines(this.rows - rows);
      this.restoreCursor();
    }
    if (cols < this.cols) {
      for (const row of this.#buffer.values()) {
        for (let x = cols; x < this.cols; x += 1) {
          row.delete(x);
        }
      }
    }
    this.rows = rows;
    this.cols = cols;
    this.#margins = null;
  }

  // ── Modes and rendition ─────────────────────────────────────────────────

  /** Turn a mode on. `private` marks the `?`-prefixed DEC modes. */
  setMode(mode: number, isPrivate: boolean): void {
    this.#applyMode(mode, isPrivate, true);
  }

  /** Turn a mode off. `private` marks the `?`-prefixed DEC modes. */
  resetMode(mode: number, isPrivate: boolean): void {
    this.#applyMode(mode, isPrivate, false);
  }

  /**
   * Set or reset one of the modes this screen models; any other is ignored.
   * Origin mode homes the cursor either way, as the reference does.
   */
  #applyMode(mode: number, isPrivate: boolean, on: boolean): void {
    if (!isPrivate) {
      if (mode === 4) {
        this.#insertMode = on;
      } else if (mode === 20) {
        this.#newLineMode = on;
      }
      return;
    }
    if (mode === 6) {
      this.#originMode = on;
      this.cursorPosition();
    } else if (mode === 7) {
      this.#autowrap = on;
    } else if (mode === 25) {
      this.cursor.hidden = !on;
    } else if (ALT_SCREEN_MODES.has(mode)) {
      this.#altModes[on ? "add" : "delete"](mode);
    }
  }

  /**
   * Apply an SGR parameter list to the pending attributes. See
   * {@link applyRendition}.
   */
  selectGraphicRendition(params: readonly number[]): void {
    applyRendition(this.cursor, params);
  }
}
