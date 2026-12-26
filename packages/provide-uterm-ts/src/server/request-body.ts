//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Reading what a request carries. */

import { parseJson } from "../control-channel/index.ts";
import { pyFloat, pyInt } from "../pycompat/index.ts";
import { refusal } from "./feature.ts";

/** A JSON string, which stays as it is, or a number that Python writes and JSON does not have. */
const STRING_OR_WORD = /("(?:[^"\\]|\\.)*")|\bNaN\b|\bInfinity\b/g;

/** What JSON reads as a number past the largest there is. */
const NOT_FINITE = "1e999";

const readJson = (text: string): unknown =>
  parseJson(text.replace(STRING_OR_WORD, (_found, text) => text ?? NOT_FINITE));

/** What some programs put before a text, which Python's reader skips. */
const BYTE_ORDER_MARK = /^\ufeff/;

/** The types of content that are JSON. */
const JSON_TYPE = /^application\/(?:[^;]+\+)?json$/i;

const NO_OBJECT = "request body must be a JSON object";

/**
 * The text of `sent`, which a request with `headers` carries as JSON: empty
 * without a body, and the refusal for one of another type, or of none, or
 * that is no UTF-8.
 *
 * A page elsewhere can send a form or plain text without asking, so what is not
 * called JSON is not taken for it.
 */
export function jsonText(headers: Headers, sent: Uint8Array): string | Response {
  if (sent.byteLength === 0) {
    return "";
  }
  const [type] = (headers.get("content-type") ?? "").split(";") as [string];
  if (!JSON_TYPE.test(type.trim())) {
    return refusal(422, NO_OBJECT);
  }
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(sent);
  } catch {
    return refusal(400, "There was an error parsing the body");
  }
}

/** What a request carries as JSON, `unreadable` for what is none, undefined without a body, or the refusal. */
async function carried(request: Request, unreadable: () => Response | undefined): Promise<unknown> {
  const text = jsonText(request.headers, await request.bytes());
  if (text instanceof Response || text === "") {
    return text || undefined;
  }
  try {
    return readJson(text.replace(BYTE_ORDER_MARK, ""));
  } catch {
    return unreadable();
  }
}

/**
 * What a request carries as JSON: undefined without a body, and the refusal for
 * one that is of another type, or of none, or cannot be read.
 */
export const sentJson = (request: Request): Promise<unknown> => carried(request, () => refusal(422, NO_OBJECT));

/** The same for a door with its own words for what cannot be read: that is undefined, like no body. */
export const readableJson = (request: Request): Promise<unknown> => carried(request, () => undefined);

/**
 * The JSON object in a request, or the refusal when there is none.
 *
 * `NaN` and `Infinity` are taken, as Python's reader takes them, and are both
 * a number that is not finite. A field that wants one that is can say so then.
 */
export async function jsonObject(request: Request): Promise<Record<string, unknown> | Response> {
  const body = await sentJson(request);
  if (body instanceof Response) {
    return body;
  }
  return typeof body === "object" && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : refusal(422, NO_OBJECT);
}

/** An optional number, which may be written as text, or the refusal when it is not one or not finite. */
export function finiteNumber(payload: Readonly<Record<string, unknown>>, key: string): number | undefined | Response {
  const raw = payload[key] ?? undefined;
  if (raw === undefined) {
    return undefined;
  }
  const value = typeof raw === "string" ? pyFloat(raw) : raw;
  return Number.isFinite(value) ? (value as number) : refusal(422, `${key} must be a finite number`);
}

/** An optional whole number, as Python's `int()` reads it, or the refusal. A flag is none anybody meant. */
export function wholeNumber(payload: Readonly<Record<string, unknown>>, key: string): number | undefined | Response {
  const raw = payload[key] ?? undefined;
  if (raw === undefined) {
    return undefined;
  }
  return (typeof raw === "boolean" ? undefined : pyInt(raw)) ?? refusal(422, `${key} must be a whole number`);
}
