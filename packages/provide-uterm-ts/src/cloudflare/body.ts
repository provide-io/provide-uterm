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

import { parseJson } from "../control-channel/index.ts";
import { pyStrip } from "../pycompat/str.ts";
import { jsonResponse } from "./http.ts";

/** The most of a body that is read, in bytes, whatever it says of its length. What every server has. */
export const MAX_BODY_BYTES = 2_097_152;

/** What whoever says of which tenant something is to be is told. That goes by who makes it. */
export const TENANT_GIVEN = "tenant_id is server-assigned and cannot be supplied";

const isString = (value: unknown): boolean => typeof value === "string";

/** `true` is no port here, nor is one that is out of range. */
const isPort = (value: unknown): boolean =>
  Number.isInteger(value) && (value as number) >= 0 && (value as number) <= 65_535;

/** What a field can be asked to be, and what that is called. */
const KINDS = {
  string: { fits: isString, wanted: "a string" },
  strings: { fits: (value: unknown) => Array.isArray(value) && value.every(isString), wanted: "a list of strings" },
  port: { fits: isPort, wanted: "a port number" },
  flag: { fits: (value: unknown) => typeof value === "boolean", wanted: "true or false" },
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
  if (Object.hasOwn(body, "tenant_id")) {
    return TENANT_GIVEN;
  }
  for (const [name, kind] of Object.entries(fields)) {
    const value = (body as Record<string, unknown>)[name] ?? undefined;
    if (value !== undefined && !KINDS[kind].fits(value)) {
      return `${name} must be ${KINDS[kind].wanted}`;
    }
  }
  return undefined;
}

/**
 * Read a body. One that is missing says nothing; one that is not JSON was to say something, so it is refused.
 *
 * @param said - What a refusal's text is called in the answer.
 */
export async function readBody(request: Request, fields: BodyFields, said = "error"): Promise<Body> {
  const text = await readText(request);
  if (text === undefined) {
    return { refusal: jsonResponse({ [said]: "request body too large" }, 413) };
  }
  const body = pyStrip(text) === "" ? {} : parsed(text);
  const problem = bodyProblem(body, fields);
  return problem === undefined
    ? { fields: body as Record<string, unknown> }
    : { refusal: jsonResponse({ [said]: problem }, 422) };
}

/** What a text says, or nothing if it is not JSON, and so no object either. */
export function parsed(text: string): unknown {
  let said: unknown;
  try {
    said = parseJson(text);
  } catch {
    // It says nothing then.
  }
  return said;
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
