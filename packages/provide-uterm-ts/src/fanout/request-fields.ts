//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What may stand in the fields of a fan-out request.
 *
 * Port of the field readers of `provide.uterm.server.bridge.fanout._routes` and
 * of `whole_number` and `finite_number` in `provide.uterm.server.routes._helpers`.
 *
 * A field of the wrong type is a mistake to be named, and not a field left out:
 * a fleet that was asked to run one after another must not run all at once
 * because the mode was misspelt.
 */

import { pyFloat, pyInt } from "../pycompat/index.ts";
import { isSessionId } from "../serverconfig/index.ts";

/** A request body that cannot be used. Its message is written for the caller. */
export class UnusableBodyError extends Error {
  /** What the caller is answered with. */
  readonly status: number;

  constructor(message: string, status = 422) {
    super(message);
    this.status = status;
  }
}

/** The fields of a request body. */
export type BodyFields = Readonly<Record<string, unknown>>;

/** What a request to create a group asks for. What it leaves to the default is undefined. */
export interface GroupFields {
  workerIds: string[];
  name: string;
  mode: "parallel" | "sequential";
  stopOnFirstError: boolean;
  errorPattern: string | undefined;
  quiesceMs: number | undefined;
  maxResponseMs: number | undefined;
  divergenceThreshold: number | undefined;
}

/** The first duration, in milliseconds, that is past 64 bits. */
const TOO_LONG_MS = 2 ** 63;
/** The longest a send may wait for a member, in milliseconds. */
const LONGEST_WAIT_MS = 600_000;
/** The longest group name, in characters. */
const LONGEST_NAME = 200;
/** The longest subject a group is shared with, in characters. */
export const LONGEST_GRANTEE = 1024;

/** The fields of `body`, which has to be a JSON object, or is what is wrong with it. */
export function fieldsOf(body: unknown): BodyFields {
  if (body instanceof UnusableBodyError) {
    throw body;
  }
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    throw new UnusableBodyError("request body must be a JSON object");
  }
  return body as BodyFields;
}

const missing = (name: string) => new UnusableBodyError(`${name} is required`);

/** The text field `name`. */
export function textField(fields: BodyFields, name: string): string {
  const { [name]: value } = fields;
  if (value === undefined) {
    throw missing(name);
  }
  if (typeof value !== "string") {
    throw new UnusableBodyError(`${name} must be a string`);
  }
  return value;
}

/** The text field `name`, which names somebody or something: neither empty nor of more than `longest` characters. */
export function nameField(fields: BodyFields, name: string, longest: number): string {
  const value = textField(fields, name);
  if (value === "") {
    throw missing(name);
  }
  if ([...value].length > longest) {
    throw new UnusableBodyError(`${name} must be a string of at most ${longest} characters`);
  }
  return value;
}

/** The optional number `name` as `read` takes it from a number or text, null being absent. */
function numberField(
  fields: BodyFields,
  name: string,
  kind: string,
  read: (value: number | string) => number | undefined,
): number | undefined {
  const value = fields[name] ?? undefined;
  if (value === undefined) {
    return undefined;
  }
  // A boolean is a number to Python, and never one the caller meant.
  const number = typeof value === "number" || typeof value === "string" ? read(value) : undefined;
  if (number === undefined || !Number.isFinite(number)) {
    throw new UnusableBodyError(`${name} must be a ${kind} number`);
  }
  return number;
}

/** The optional duration `name`, at most the longest a send may wait. */
export function millisecondsField(fields: BodyFields, name: string): number | undefined {
  const duration = numberField(fields, name, "whole", (value) => {
    const whole = pyInt(value) ?? TOO_LONG_MS;
    return Math.abs(whole) < TOO_LONG_MS ? whole : undefined;
  });
  if (duration !== undefined && !(duration >= 0 && duration <= LONGEST_WAIT_MS)) {
    throw new UnusableBodyError(`${name} must be a whole number from 0 to ${LONGEST_WAIT_MS}`);
  }
  return duration;
}

/** The optional number `name`, from 0 to 1. */
function fractionField(fields: BodyFields, name: string): number | undefined {
  const fraction = numberField(fields, name, "finite", (value) => pyFloat(String(value)));
  if (fraction !== undefined && !(fraction >= 0 && fraction <= 1)) {
    throw new UnusableBodyError(`${name} must be a number from 0 to 1`);
  }
  return fraction;
}

/** What a body asks a new group to be. */
export function groupFields(fields: BodyFields): GroupFields {
  // Left out is no members; given as something else is a mistake, and not a
  // group without members.
  const { worker_ids: workerIds = [] } = fields;
  if (!Array.isArray(workerIds) || !workerIds.every((workerId) => typeof workerId === "string")) {
    throw new UnusableBodyError("worker_ids must be a list of strings");
  }
  if (!workerIds.every(isSessionId)) {
    throw new UnusableBodyError("worker_ids must be a list of session ids");
  }
  // No route adds one later.
  if (workerIds.length === 0) {
    throw missing("worker_ids");
  }
  const name = nameField(fields, "name", LONGEST_NAME);
  const { mode = "parallel", stop_on_first_error: stopOnFirstError = false } = fields;
  if (mode !== "parallel" && mode !== "sequential") {
    throw new UnusableBodyError("mode must be parallel or sequential");
  }
  if (typeof stopOnFirstError !== "boolean") {
    throw new UnusableBodyError("stop_on_first_error must be true or false");
  }
  return {
    workerIds: [...workerIds],
    name,
    mode,
    stopOnFirstError,
    errorPattern: (fields.error_pattern ?? undefined) === undefined ? undefined : textField(fields, "error_pattern"),
    quiesceMs: millisecondsField(fields, "quiesce_ms"),
    maxResponseMs: millisecondsField(fields, "max_response_ms"),
    divergenceThreshold: fractionField(fields, "divergence_threshold"),
  };
}
