//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading a request's JSON body, and what may stand in its fields.
 *
 * Port of `provide.uterm.cloudflare.api._body`. A body of the wrong type is the
 * caller's mistake, so it is answered with a 4xx that says what is wrong with
 * it, and nothing of it is stored.
 */

import { jsonResponse } from "./http.ts";

/** The most of a body that is read, in bytes. */
export const MAX_BODY_BYTES = 65_536;

const isString = (value: unknown): boolean => typeof value === "string";

/** What a field can be asked to be, and what that is called. */
const KINDS = {
  string: { fits: isString, wanted: "a string" },
  strings: { fits: (value: unknown) => Array.isArray(value) && value.every(isString), wanted: "a list of strings" },
} as const;

/** The kinds of a body's fields. */
export type BodyFields = Readonly<Record<string, keyof typeof KINDS>>;

/** What a body says, or the answer to one that cannot be used. */
export type Body =
  | { readonly fields: Record<string, unknown>; readonly refusal?: never }
  | { readonly fields?: never; readonly refusal: Response };

/**
 * What is wrong with a body, or nothing.
 *
 * A field that is absent or null has no wrong type: it gets its default.
 */
export function bodyProblem(body: unknown, fields: BodyFields): string | undefined {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return "request body must be a JSON object";
  }
  for (const [name, kind] of Object.entries(fields)) {
    const value = (body as Record<string, unknown>)[name] ?? undefined;
    if (value !== undefined && !KINDS[kind].fits(value)) {
      return `${name} must be ${KINDS[kind].wanted}`;
    }
  }
  return undefined;
}

/** Read a body. One that is missing, or not JSON, says nothing. */
export async function readBody(request: Request, fields: BodyFields): Promise<Body> {
  const text = await readText(request);
  if (text === undefined) {
    return { refusal: jsonResponse({ error: "request body too large" }, 413) };
  }
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    return { fields: {} };
  }
  const problem = bodyProblem(body, fields);
  return problem === undefined
    ? { fields: body as Record<string, unknown> }
    : { refusal: jsonResponse({ error: problem }, 422) };
}

/** A body's text, or nothing of one that is too long. */
export async function readText(request: Request): Promise<string | undefined> {
  const chunks: Uint8Array[] = [];
  let length = 0;
  for await (const chunk of (request.body ?? []) as AsyncIterable<Uint8Array>) {
    length += chunk.byteLength;
    if (length > MAX_BODY_BYTES) {
      return undefined;
    }
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString("utf-8");
}
