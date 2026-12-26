//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Reading what a request carries. */

import { parseJson } from "../control-channel/index.ts";
import { pyFloat, pyInt } from "../pycompat/index.ts";
import { refusal } from "./feature.ts";

/** A JSON string, which stays as it is, or a number that Python writes and JSON does not have. */
const STRING_OR_WORD = /"(?:[^"\\]|\\.)*"|\bNaN\b|\bInfinity\b/g;

/** What JSON reads as a number past the largest there is. */
const NOT_FINITE = "1e999";

/** What a request carries as JSON, or undefined when that is what it does not carry. */
export async function jsonBody(request: Request): Promise<unknown> {
  try {
    const text = await request.text();
    return parseJson(text.replace(STRING_OR_WORD, (found) => (found.startsWith('"') ? found : NOT_FINITE)));
  } catch {
    return undefined;
  }
}

/**
 * The JSON object in a request, or the refusal when there is none.
 *
 * `NaN` and `Infinity` are taken, as Python's reader takes them, and are both
 * a number that is not finite. A field that wants one that is can say so then.
 */
export async function jsonObject(request: Request): Promise<Record<string, unknown> | Response> {
  const body = await jsonBody(request);
  return typeof body === "object" && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : refusal(422, "request body must be a JSON object");
}

/** An optional number, which may be written as text, or the refusal when it is not one or not finite. */
export function finiteNumber(payload: Readonly<Record<string, unknown>>, key: string): number | undefined | Response {
  const raw = payload[key] ?? undefined;
  if (raw === undefined) {
    return undefined;
  }
  const value = typeof raw === "string" ? pyFloat(raw) : raw;
  return typeof value === "number" && Number.isFinite(value) ? value : refusal(422, `${key} must be a finite number`);
}

/** An optional whole number, as Python's `int()` reads it, or the refusal. A flag is none anybody meant. */
export function wholeNumber(payload: Readonly<Record<string, unknown>>, key: string): number | undefined | Response {
  const raw = payload[key] ?? undefined;
  if (raw === undefined) {
    return undefined;
  }
  return (typeof raw === "boolean" ? undefined : pyInt(raw)) ?? refusal(422, `${key} must be a whole number`);
}
