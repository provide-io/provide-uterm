//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the file of one captured session says.
 *
 * Port of the format in `provide.uterm.server.capture_record`. A file is read
 * only if it is a record of a format known here, judged by the JSON it holds,
 * so that every implementation takes and refuses the same files. Within a
 * format builds may differ in the keys of the definition: one that is not
 * known is passed over, and one that is missing takes its default, except for
 * those that say which login, connector and readers a session has.
 */

import { canonicalTenantId } from "../auth/index.ts";
import { parseJson } from "../control-channel/index.ts";
import { asPyFloat, PyFloat, PyInt, pyJsonDumps, pyJsonLoads } from "../pycompat/index.ts";
import type { SessionDefinition } from "../server/session-status.ts";

const FORMAT_VERSION = 1;

/** The largest file written or read: it bounds what a planted one makes startup read. */
export const MAX_RECORD_BYTES = 16 * 1024 * 1024;

const REQUIRED_KEYS = ["session_id", "connector_type", "connector_config", "owner", "tenant_id", "visibility"];

/** The id of a login that PAM told of: who, which process, and when that began. */
const PAM_CAPTURE_ID = /^pam-([A-Za-z0-9_-]+)-capture-([0-9]+)-([0-9]+)$/;
const MAX_ID_LENGTH = 200;
const INT64_MAX = 2n ** 63n - 1n;

/** The definition of a session as a file holds it: all of it, whatever this server has no use for. */
export interface KeptDefinition extends SessionDefinition {
  presence: boolean;
  auto_transfer_idle_s: number;
  keystroke_queue: "display" | "replay";
  keystroke_replay_confirm: boolean;
}

/** The process that a session was made for. */
export interface Login {
  pid: number;
  startTicks: number;
}

/** One captured session, as its file holds it. */
export interface CaptureRecord {
  readonly definition: KeptDefinition;
  readonly recordingInstance: string;
  /** What it last showed, if anything was ever seen. */
  readonly screen: { ansi: string; cols: number; rows: number } | undefined;
  /** The rows above that, oldest first. */
  readonly scrollback: readonly string[];
  readonly savedAt: number;
  /** Only once it has ended. */
  readonly endedAt: number | undefined;
}

/** A session that exists, or one that has ended. */
export type RecordKind = "live" | "previous";

/** A file that is not a record this server would have written. */
export class RecordError extends Error {}

/** The login a session's id names, if PAM told of it. */
export function loginOf(sessionId: string): Login | undefined {
  const [, , pid = "", ticks = ""] = (sessionId.length <= MAX_ID_LENGTH && PAM_CAPTURE_ID.exec(sessionId)) || [];
  const login = { pid: Number(pid), startTicks: Number(ticks) };
  // A number that is not exact might be another login's.
  return pid !== "" && Number.isSafeInteger(login.pid) && Number.isSafeInteger(login.startTicks) ? login : undefined;
}

/** The user such an id names. */
export function pamUserOf(sessionId: string): string | undefined {
  return PAM_CAPTURE_ID.exec(sessionId)?.[1];
}

/** What of a definition is not yet that of a file. */
export function keptDefinition(definition: SessionDefinition): KeptDefinition {
  return {
    presence: false,
    auto_transfer_idle_s: 30,
    keystroke_queue: "display",
    keystroke_replay_confirm: true,
    ...definition,
  };
}

type Json = Readonly<Record<string, unknown>>;
type Check = (value: unknown) => boolean;

const isObject = (value: unknown): value is Json =>
  typeof value === "object" &&
  value !== null &&
  !Array.isArray(value) &&
  !(value instanceof PyFloat) &&
  !(value instanceof PyInt);
const isText: Check = (value) => typeof value === "string";
const isFlag: Check = (value) => typeof value === "boolean";
const isTextList: Check = (value) => Array.isArray(value) && value.every(isText);
const orNull =
  (check: Check): Check =>
  (value) =>
    value === null || check(value);
const oneOf =
  (...values: string[]): Check =>
  (value) =>
    values.includes(value as string);

/** A whole number that was written as one, of at most 64 bits. */
const isInteger: Check = (value) => {
  if (value instanceof PyInt) {
    const whole = BigInt(value.text);
    return whole <= INT64_MAX && whole >= -INT64_MAX - 1n;
  }
  return Number.isInteger(value);
};

const DATE_TIME = /^(\d{4}-\d{2}-\d{2})T([01]\d|2[0-3]):[0-5]\d:[0-5]\d(\.\d{1,9})?(Z|[+-]([01]\d|2[0-3]):[0-5]\d)$/;

/** A moment as RFC 3339 writes it, on a day that there was. */
const isMoment: Check = (value) => {
  const day = typeof value === "string" ? DATE_TIME.exec(value)?.[1] : undefined;
  const time = Date.parse(`${day}T00:00:00Z`);
  return !Number.isNaN(time) && new Date(time).toISOString().startsWith(day as string);
};

/** Seconds since 1970, which no format calls negative. */
const isTime: Check = (value) => Number.isFinite(value) && (value as number) >= 0;

/** What each key of a definition is, in the order in which they are written. */
const DEFINITION_KEYS: ReadonlyMap<string, Check> = new Map<string, Check>([
  ["session_id", isText],
  ["display_name", isText],
  ["connector_type", isText],
  ["connector_config", isObject],
  ["input_mode", oneOf("open", "hijack")],
  ["auto_start", isFlag],
  ["tags", isTextList],
  ["recording_enabled", orNull(isFlag)],
  ["created_at", isMoment],
  ["owner", orNull(isText)],
  ["tenant_id", orNull((value) => typeof value === "string" && canonicalTenantId(value) === value)],
  ["visibility", oneOf("public", "operator", "private")],
  ["ephemeral", isFlag],
  ["presence", isFlag],
  ["auto_transfer_idle_s", isInteger],
  ["keystroke_queue", oneOf("display", "replay")],
  ["keystroke_replay_confirm", isFlag],
]);

function need(isSo: boolean, what: string): void {
  if (!isSo) {
    throw new RecordError(what);
  }
}

/** The definition in a file, and the keys of it that are passed over. */
function definitionIn(typed: unknown, plain: Json, sessionId: string): [KeptDefinition, string[]] {
  if (!isObject(typed)) {
    throw new RecordError("bad session");
  }
  for (const key of REQUIRED_KEYS) {
    need(Object.hasOwn(typed, key), `bad session: ${key}`);
  }
  need(typed.session_id === sessionId, "session id is not the file's name");
  need(typed.connector_type === "pty_capture", "not a capture session");
  const known: Record<string, unknown> = {
    display_name: sessionId,
    input_mode: "open",
    auto_start: true,
    tags: [],
    recording_enabled: null,
    created_at: new Date().toISOString(),
    ephemeral: false,
  };
  for (const [key, check] of DEFINITION_KEYS) {
    if (Object.hasOwn(typed, key)) {
      need(check(typed[key]), `bad session: ${key}`);
      known[key] = plain[key];
    }
  }
  const ignored = Object.keys(typed).filter((key) => !DEFINITION_KEYS.has(key));
  return [keptDefinition(known as unknown as SessionDefinition), ignored.sort()];
}

const hasExactly = (value: Json, ...keys: string[]) =>
  Object.keys(value).length === keys.length && keys.every((key) => Object.hasOwn(value, key));

/** The same text twice: as numbers are written in it, and as they are used here. */
function jsonIn(content: Uint8Array): { typed: Json; plain: Json } {
  try {
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(content);
    const plain = parseJson(text);
    const typed = pyJsonLoads(text);
    if (isObject(typed)) {
      return { typed, plain: plain as Json };
    }
  } catch {
    // Not text, not JSON, or nested too deep: nothing that was written here.
  }
  throw new RecordError("not an object");
}

/**
 * Read the file of `sessionId`.
 *
 * @throws {RecordError} When it is not what this server would have written.
 * @returns The record, and the keys of its definition that nothing here knows.
 */
export function parseRecord(
  content: Uint8Array,
  sessionId: string,
  kind: RecordKind,
): { record: CaptureRecord; ignoredKeys: string[] } {
  const { typed, plain } = jsonIn(content);
  const { format, login, screen, scrollback } = typed;
  need(isInteger(format) && Number(plain.format) >= 1, "unknown format");
  need(format === FORMAT_VERSION, `newer format: ${format instanceof PyInt ? format.text : format}`);
  need(typed.kind === kind, `not a ${kind} record`);
  const [definition, ignoredKeys] = definitionIn(typed.session, plain.session as Json, sessionId);
  const named = loginOf(sessionId);
  need(
    named !== undefined &&
      isObject(login) &&
      hasExactly(login, "pid", "start_ticks") &&
      login.pid === named.pid &&
      login.start_ticks === named.startTicks,
    "login is not the one the id names",
  );
  need(isText(typed.recording_instance) && typed.recording_instance !== "", "bad recording instance");
  const shown = plain.screen as { ansi: string; cols: number; rows: number } | null;
  need(
    screen === null ||
      (isObject(screen) &&
        hasExactly(screen, "ansi", "cols", "rows") &&
        isText(screen.ansi) &&
        [screen.cols, screen.rows].every((side) => isInteger(side) && Number(side) > 0)),
    "bad screen",
  );
  need(isTextList(scrollback), "bad scrollback");
  need(isTime(plain.saved_at), "bad saved_at");
  need(kind === "previous" ? isTime(plain.ended_at) : !Object.hasOwn(plain, "ended_at"), "bad ended_at");
  return {
    record: {
      definition,
      recordingInstance: String(typed.recording_instance),
      screen: shown ?? undefined,
      scrollback: scrollback as string[],
      savedAt: Number(plain.saved_at),
      endedAt: kind === "previous" ? Number(plain.ended_at) : undefined,
    },
    ignoredKeys,
  };
}

function encoded(record: CaptureRecord, login: Login, scrollback: readonly string[]): Uint8Array {
  const { definition, screen, endedAt } = record;
  const kept = definition as unknown as Json;
  const text = pyJsonDumps(
    {
      format: FORMAT_VERSION,
      kind: endedAt === undefined ? "live" : "previous",
      session: Object.fromEntries([...DEFINITION_KEYS.keys()].map((key) => [key, kept[key]])),
      recording_instance: record.recordingInstance,
      login: { pid: login.pid, start_ticks: login.startTicks },
      screen: screen === undefined ? null : { ansi: screen.ansi, cols: screen.cols, rows: screen.rows },
      scrollback,
      saved_at: asPyFloat(record.savedAt),
      ...(endedAt !== undefined && { ended_at: asPyFloat(endedAt) }),
    },
    { sortKeys: false },
  );
  return new TextEncoder().encode(text);
}

/**
 * The content of a record's file.
 *
 * @throws {RecordError} When it can have none.
 */
export function encodeRecord(record: CaptureRecord): Uint8Array {
  const login = loginOf(record.definition.session_id);
  if (login === undefined) {
    throw new RecordError(`not a PAM capture session: ${record.definition.session_id}`);
  }
  const whole = encoded(record, login, record.scrollback);
  // It is the scrollback that outgrows the limit, and the screen that matters most.
  const content = whole.length > MAX_RECORD_BYTES ? encoded(record, login, []) : whole;
  need(content.length <= MAX_RECORD_BYTES, `${content.length} bytes is too large`);
  return content;
}
