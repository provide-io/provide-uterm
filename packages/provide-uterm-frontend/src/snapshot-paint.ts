//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Painting a `snapshot` frame into a terminal that then resumes the live stream.
 *
 * The live bytes after a snapshot assume the cursor is where the program left
 * it. A program that paints with relative movement (CUU/CUD/CUF, CR, LF; never
 * CUP) draws everything in the wrong place on a terminal whose cursor sits
 * where the painted rows happened to end.
 *
 * An emulator's ANSI screen carries that state itself: it ends with the cursor
 * position, pen and modes (see `screen_state_suffix` in the core package). A
 * plain-text screen -- the bridges' snapshots are `get_snapshot()["screen"]`,
 * rows of characters and nothing else -- cannot, and there the frame's
 * `cursor` field is the only source. So the cursor is placed from the frame
 * exactly when the screen has no escape sequences in it: a screen with any
 * either positions the cursor itself or was never an emulated screen (a raw
 * output replay, which leaves its own cursor), and moving it would undo that.
 */

/** Reset, clear and home: the state a snapshot is painted from. */
export const SNAPSHOT_PREAMBLE = "\x1b[!p\x1b[2J\x1b[H";

/** A snapshot's rows as terminal output: rows are joined with a bare LF. */
export function snapshotRows(screen: string): string {
  return screen.replace(/\n/g, "\r\n");
}

function cursorCoordinate(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 ? value : undefined;
}

/**
 * The CUP that leaves the cursor where a plain-text snapshot says it is, or
 * `""` when the screen positions it itself or the frame names no cursor.
 *
 * `x` may equal the width: an emulator records a cursor that has just drawn
 * into the last column that way. CUP cannot address the deferred wrap, so the
 * terminal clamps it to the last column, which is the nearest it can get.
 */
export function snapshotCursorRestore(screen: string, cursor: unknown): string {
  if (screen.includes("\x1b") || typeof cursor !== "object" || cursor === null) {
    return "";
  }
  const { x, y } = cursor as { x?: unknown; y?: unknown };
  const column = cursorCoordinate(x);
  const row = cursorCoordinate(y);
  if (column === undefined || row === undefined) {
    return "";
  }
  return `\x1b[${row + 1};${column + 1}H`;
}

/** Workers can send an independent visual repaint. Only drawing, cursor,
 * scrolling and the terminal modes needed by full-screen applications are
 * valid. Refuse the whole update on a control string, query or partial CSI. */
function safeRepaint(value: unknown): value is string {
  if (typeof value !== "string" || !value || value.length > 1_048_576) return false;
  // Absolute keyboard settings only. Replaying a push or query has side effects.
  const inputMode = /\[(?:=(?:[0-9]|[12][0-9]|3[01])u|>4;[012]m)/y;
  const csi = /\[(\??)([0-9;]{0,96})([ABCDFGHJKfmhlr])/y;
  for (let i = 0; i < value.length; ) {
    const code = value.charCodeAt(i++);
    if (code === 27) {
      inputMode.lastIndex = i;
      if (inputMode.test(value)) {
        i = inputMode.lastIndex;
        continue;
      }
      csi.lastIndex = i;
      const match = csi.exec(value);
      if (!match) return false;
      const [, priv, params, action] = match;
      if (action === "h" || action === "l") {
        const allowed = priv ? DEC_MODES : ANSI_MODES;
        if (!params?.split(";").every((n) => allowed.has(n))) return false;
      } else if (priv) return false;
      i = csi.lastIndex;
    } else if ((code < 32 && code !== 10 && code !== 13) || (code >= 127 && code <= 159)) return false;
  }
  return true;
}

const DEC_MODES = new Set([
  "1",
  "6",
  "7",
  "9",
  "25",
  "47",
  "1000",
  "1002",
  "1003",
  "1004",
  "1005",
  "1006",
  "1015",
  "1016",
  "1047",
  "1049",
  "2004",
]);
const ANSI_MODES = new Set(["4", "20"]);

/** Repaints already carry CRLF and the cursor. Never apply the plain cursor twice. */
export function paintSnapshot(write: (text: string) => void, screen: string, cursor: unknown, repaint: unknown): void {
  write(SNAPSHOT_PREAMBLE);
  if (safeRepaint(repaint)) {
    write(repaint);
    return;
  }
  write(snapshotRows(screen));
  const restore = snapshotCursorRestore(screen, cursor);
  if (restore) write(restore);
}
