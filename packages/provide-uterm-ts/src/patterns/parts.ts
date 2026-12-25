//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a pattern is made of, as CPython's own parser puts it. */

/** Flags of a pattern or of a part of it, as `re` numbers them. */
export const IGNORECASE = 2;
export const MULTILINE = 8;
export const DOTALL = 16;
export const UNICODE = 32;
export const VERBOSE = 64;
export const ASCII = 256;
/** Which characters `\d`, `\s` and `\w` are. */
export const TYPE_FLAGS = ASCII | UNICODE;

export type Category = "digit" | "space" | "word";

/** What a set names. */
export type Member =
  | { op: "literal"; code: number }
  | { op: "range"; first: number; last: number }
  | { op: "category"; name: Category; not: boolean };

/** Where a search has to be. */
export type Place = "beginning" | "beginning_string" | "boundary" | "non_boundary" | "end" | "end_string";

/** How a part is repeated: as often as it can be, as seldom, or without giving anything back. */
export type Greed = "max" | "min" | "possessive";

/** One character out of some. */
export type Single =
  | { op: "literal" | "not_literal"; code: number }
  | { op: "any" }
  | { op: "in"; not: boolean; members: Member[] };

export type Part =
  | Single
  | { op: "at"; place: Place }
  | { op: "branch"; ways: Part[][] }
  | { op: "subpattern"; group: number | undefined; on: number; off: number; parts: Part[] }
  | { op: "atomic"; parts: Part[] }
  | { op: "repeat"; greed: Greed; least: number; most: number; parts: Part[] }
  | { op: "groupref"; group: number }
  | { op: "conditional"; group: number; yes: Part[]; no: Part[] | undefined }
  | { op: "assert"; ahead: boolean; not: boolean; parts: Part[] }
  | { op: "failure" };

/** A pattern that was read. */
export interface Parsed {
  parts: Part[];
  /** The flags it was given, and those it sets for all of itself. */
  flags: number;
  /** The least and the most characters that each group matches, by its number. */
  widths: readonly Width[];
}

export type Width = readonly [least: number, most: number];

/** Whether a part stands for one character. */
export function isSingle(part: Part): part is Single {
  return part.op === "literal" || part.op === "not_literal" || part.op === "any" || part.op === "in";
}
