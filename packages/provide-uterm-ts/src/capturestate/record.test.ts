//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The files of captured sessions, held to the rows that every implementation reads and writes alike. */

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { TESTDATA_DIR } from "../testing/golden.ts";
import {
  type CaptureRecord,
  encodeRecord,
  keptDefinition,
  loginOf,
  MAX_RECORD_BYTES,
  pamUserOf,
  parseRecord,
  type RecordKind,
} from "./record.ts";

type Row = { name: string; kind: RecordKind; error: string };
interface Corpus {
  session_id: string;
  records: Record<RecordKind, Record<string, unknown>>;
  refusals: Row[];
  accepted: { name: string; session: unknown; ignored_keys: string[] }[];
  bad_files: { name: string; content_b64: string; error: string }[];
}

const TEXT = readFileSync(
  join(TESTDATA_DIR, "../../provide-uterm-go/capturestate/testdata/capture_record_golden.json"),
  "utf-8",
);
const corpus = JSON.parse(TEXT) as Corpus;
const ID = corpus.session_id;

/** The file in the row called `name`, as the corpus writes it: a number that is parsed first says less. */
function fileOf(name: string): Uint8Array {
  const from = TEXT.indexOf('"data":', TEXT.indexOf(`"name": ${JSON.stringify(name)}`)) + '"data":'.length;
  for (let end = TEXT.indexOf("\n", from); ; end = TEXT.indexOf("\n", end + 1)) {
    const text = TEXT.slice(from, end).trim().replace(/,$/, "");
    try {
      JSON.parse(text);
      return Buffer.from(text);
    } catch {
      // Not the end of it yet.
    }
  }
}

const parsed = (content: Uint8Array | string, kind: RecordKind = "live") => parseRecord(Buffer.from(content), ID, kind);
const live = () =>
  structuredClone(corpus.records.live) as Record<string, unknown> & { session: Record<string, unknown> };

describe("a record", () => {
  it.each(["live", "previous"] as const)("reads and writes a %s one", (kind) => {
    const { record, ignoredKeys } = parsed(JSON.stringify(corpus.records[kind]), kind);
    expect(ignoredKeys).toEqual([]);
    expect(record).toMatchObject({
      recordingInstance: "0123456789abcdef0123456789abcdef", // pragma: allowlist secret
      savedAt: 1760875200.5,
      endedAt: kind === "previous" ? 1760875260.25 : undefined,
    });
    // To the byte, in the order and with the words of the reference.
    const python = JSON.stringify(corpus.records[kind]).replaceAll("\u001b", "\\u001b");
    expect(Buffer.from(encodeRecord(record)).toString()).toBe(python);
  });

  it.each(corpus.refusals.map((row) => [row.name, row] as const))("is not %s", (name, { kind, error }) => {
    expect(() => parsed(fileOf(name), kind)).toThrow(new Error(error));
  });

  it.each(corpus.accepted.map((row) => [row.name, row] as const))("is %s", (name, { session, ignored_keys }) => {
    const { record, ignoredKeys } = parsed(fileOf(name));
    expect(record.definition).toEqual(session);
    expect(ignoredKeys).toEqual(ignored_keys);
  });

  it.each(corpus.bad_files.map((row) => [row.name, row] as const))("is not %s", (_name, { content_b64, error }) => {
    expect(() => parsed(Buffer.from(content_b64, "base64"))).toThrow(new Error(error));
  });

  it("was made now if it does not say when", () => {
    const file = live();
    delete file.session.created_at;
    const { definition } = parsed(JSON.stringify(file)).record;
    expect(Math.abs(Date.now() - Date.parse(definition.created_at))).toBeLessThan(60_000);
  });

  it.each([
    ["2026-10-19T12:00:00.123456789+05:30", true],
    ["2024-02-29T23:59:59-23:59", true],
    ["2026-02-29T12:00:00Z", false],
    ["2026-10-19T24:00:00Z", false],
    ["2026-10-19T12:60:00Z", false],
    ["2026-10-19T12:00:60Z", false],
    ["2026-10-19T12:00:00+24:00", false],
    ["2026-10-19T12:00:00.1234567891Z", false],
    [" 2026-10-19T12:00:00Z", false],
    ["2026-10-19T12:00:00Z\n", false],
    ["2026-13-19T12:00:00Z", false],
    [20261019, false],
  ])("was made at %j: %s", (created_at, isMoment) => {
    const file = live();
    file.session.created_at = created_at;
    const read = () => parsed(JSON.stringify(file)).record.definition.created_at;
    isMoment ? expect(read()).toBe(created_at) : expect(read).toThrow("bad session: created_at");
  });

  it.each([
    ["acme", true],
    ["Acme", true],
    ["ac me", false],
    [" acme", false],
    ["", false],
    [7, false],
  ])("is of tenant %j: %s", (tenant_id, isTenant) => {
    const file = live();
    file.session.tenant_id = tenant_id;
    const read = () => parsed(JSON.stringify(file)).record.definition.tenant_id;
    isTenant ? expect(read()).toBe(tenant_id) : expect(read).toThrow("bad session: tenant_id");
  });

  it.each([
    ['"auto_transfer_idle_s":9223372036854775807', true],
    ['"auto_transfer_idle_s":9223372036854775808', false],
    ['"auto_transfer_idle_s":-9223372036854775808', true],
    ['"auto_transfer_idle_s":-9223372036854775809', false],
  ])("holds whole numbers of 64 bits: %s, %s", (idle, fits) => {
    const text = JSON.stringify(live()).replace(/"auto_transfer_idle_s":\d+/, idle);
    fits ? expect(() => parsed(text)).not.toThrow() : expect(() => parsed(text)).toThrow("auto_transfer_idle_s");
  });

  it("names a format that is far newer", () => {
    const text = JSON.stringify(live()).replace('"format":1', '"format":9007199254740993');
    expect(() => parsed(text)).toThrow(new Error("newer format: 9007199254740993"));
  });

  it("may have shown nothing", () => {
    const { record } = parsed(JSON.stringify({ ...live(), screen: null }));
    expect(record.screen).toBeUndefined();
    expect(JSON.parse(Buffer.from(encodeRecord(record)).toString()).screen).toBeNull();
  });
});

describe("what fits in a file", () => {
  const record = (ansi: string, scrollback: string[]): CaptureRecord => ({
    ...parsed(JSON.stringify(live())).record,
    screen: { ansi, cols: 80, rows: 24 },
    scrollback,
  });

  it("is the screen before the scrollback", () => {
    const content = encodeRecord(record("deck", ["x".repeat(MAX_RECORD_BYTES)]));
    expect(parsed(content).record).toMatchObject({ screen: { ansi: "deck" }, scrollback: [] });
  });

  it("is so much and no more", () => {
    const length = encodeRecord(record("", [])).length;
    const largest = "x".repeat(MAX_RECORD_BYTES - length);
    expect(encodeRecord(record(largest, []))).toHaveLength(MAX_RECORD_BYTES);
    expect(() => encodeRecord(record(`${largest}x`, []))).toThrow(`${MAX_RECORD_BYTES + 1} bytes is too large`);
  });

  it("is a login that PAM told of", () => {
    const { definition, ...rest } = record("", []);
    const other = { ...rest, definition: { ...definition, session_id: "one" } };
    expect(() => encodeRecord(other)).toThrow("not a PAM capture session: one");
  });
});

it.each([
  ["pam-ann-capture-7-12", { pid: 7, startTicks: 12 }, "ann"],
  ["pam-a-capture-1-2-capture-7-12", { pid: 7, startTicks: 12 }, "a-capture-1-2"],
  ["pam-ann-capture-7-r0a1b2c3", undefined, undefined],
  ["pam-an n-capture-7-12", undefined, undefined],
  ["pam--capture-7-12", undefined, undefined],
  ["xpam-ann-capture-7-12", undefined, undefined],
  ["pam-ann-capture-7-12\n", undefined, undefined],
  ["pam-ann-capture-99999999999999999999-12", undefined, "ann"],
  ["pam-ann-capture-7-99999999999999999999", undefined, "ann"],
  [`pam-${"a".repeat(187)}-capture-7-1`, undefined, "a".repeat(187)],
  [`pam-${"a".repeat(184)}-capture-7-1`, { pid: 7, startTicks: 1 }, "a".repeat(184)],
])("%s is the login %j of %s", (sessionId, login, user) => {
  expect(loginOf(sessionId)).toEqual(login);
  expect(pamUserOf(sessionId)).toBe(user);
});

it("keeps what a definition says of what this server has no use for", () => {
  const definition = keptDefinition({ session_id: "one", keystroke_queue: "replay" } as never);
  expect(definition).toEqual({
    session_id: "one",
    presence: false,
    auto_transfer_idle_s: 30,
    keystroke_queue: "replay",
    keystroke_replay_confirm: true,
  });
});
