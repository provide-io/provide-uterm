//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the requests about a lease ask for, and the mode a worker names.
 *
 * Port of the models of `provide.uterm.server.bridge.models`, with their
 * defaults and limits. Whatever is wrong is refused with one sentence, where the
 * reference's framework has a list.
 */

import type { InputMode } from "../hub/index.ts";
import { refusal } from "./feature.ts";
import { sentJson } from "./request-body.ts";

type Fields = Readonly<Record<string, unknown>>;

/** A field that is missing or holds what it may not. */
class UnusableFieldError extends Error {}

/** A whole number as text, as the reference's models take one. */
const WHOLE = /^\s*[+-]?[0-9]+(?:_[0-9]+)*(?:\.0+)?\s*$/;

function whole(fields: Fields, name: string, fallback: number, [least, most]: readonly [number, number]): number {
  const { [name]: given = fallback } = fields;
  const isNumber = typeof given === "string" ? WHOLE.test(given) : ["number", "boolean"].includes(typeof given);
  const value = isNumber ? Number(typeof given === "string" ? given.replaceAll("_", "") : given) : Number.NaN;
  if (!Number.isInteger(value) || value < least || value > most) {
    throw new UnusableFieldError(`${name} must be a whole number from ${least} to ${most}`);
  }
  return value;
}

function text(fields: Fields, name: string, [least, most]: readonly [number, number], fallback?: string): string {
  const { [name]: given = fallback } = fields;
  const length = typeof given === "string" ? [...given].length : Number.NaN;
  if (!(length >= least && length <= most)) {
    throw new UnusableFieldError(`${name} must be a string of ${least} to ${most} characters`);
  }
  return given as string;
}

const optionalText = (fields: Fields, name: string): string | undefined =>
  (fields[name] ?? undefined) === undefined ? undefined : text(fields, name, [0, 200]);

const leaseSeconds = (fields: Fields): number => whole(fields, "lease_s", 90, [1, 14_400]);

/** The fields of a body, which may be missing where every one of them has a default. */
async function read<Asked>(
  request: Request,
  isOptional: boolean,
  asked: (fields: Fields) => Asked,
): Promise<Asked | Response> {
  let body = await sentJson(request);
  if (body instanceof Response) {
    return body;
  }
  if (isOptional) {
    body ??= {};
  }
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return refusal(422, "request body must be a JSON object");
  }
  try {
    return asked(body as Fields);
  } catch (error) {
    return refusal(422, (error as UnusableFieldError).message);
  }
}

export interface Acquire {
  owner: string;
  leaseS: number;
}

/** Who wants the lease, and for how long. */
export const acquireOf = (request: Request): Promise<Acquire | Response> =>
  read(request, true, (fields) => ({
    owner: text(fields, "owner", [1, 200], "operator"),
    leaseS: leaseSeconds(fields),
  }));

/** For how long the lease is to last from now on. */
export const heartbeatOf = (request: Request): Promise<Pick<Acquire, "leaseS"> | Response> =>
  read(request, true, (fields) => ({ leaseS: leaseSeconds(fields) }));

export interface Send {
  keys: string;
  expectPromptId: string | undefined;
  expectRegex: string | undefined;
  timeoutMs: number;
  pollIntervalMs: number;
}

/** What is typed, and the screen it waits for. */
export const sendOf = (request: Request): Promise<Send | Response> =>
  read(request, false, (fields) => ({
    keys: text(fields, "keys", [0, 10_000]),
    expectPromptId: optionalText(fields, "expect_prompt_id"),
    expectRegex: optionalText(fields, "expect_regex"),
    timeoutMs: whole(fields, "timeout_ms", 2000, [100, 30_000]),
    pollIntervalMs: whole(fields, "poll_interval_ms", 120, [50, 5000]),
  }));

/** The mode that a worker says it is in, spelled exactly so. */
export const inputModeOf = (request: Request): Promise<{ mode: InputMode } | Response> =>
  read(request, false, ({ input_mode: mode }) => {
    if (mode !== "hijack" && mode !== "open") {
      throw new UnusableFieldError("input_mode must be hijack or open");
    }
    return { mode };
  });
