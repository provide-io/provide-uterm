//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The captured sessions that outlive a restart, and what those that ended leave.
 *
 * Port of `CaptureStateStore` in `provide.uterm.server.capture_state`. A
 * captured session is a login that goes on when the server stops: its program
 * connects again to the same socket. Each one is kept in
 * `<state_dir>/live/<id>.json` while it exists, and in
 * `<state_dir>/previous/<id>.json` for some days once it has ended.
 *
 * Only a session that PAM told of is kept: its id names the process by number
 * and start, which is what proves afterwards that the login is still the same.
 * The files hold the screen unredacted, because it is painted back; so they
 * are private, and what a reader is shown is redacted on the way out.
 */

import { randomBytes } from "node:crypto";
import { readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import type { SessionDefinition } from "../server/session-status.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import {
  errnoName,
  isPrivateDirectory,
  makePrivateDirectory,
  readPrivateFile,
  TEMPORARY_PREFIX,
  writePrivateFile,
} from "./files.ts";
import {
  type CaptureRecord,
  encodeRecord,
  type KeptDefinition,
  keptDefinition,
  loginOf,
  pamUserOf,
  parseRecord,
  RecordError,
  type RecordKind,
} from "./record.ts";

/**
 * The most previous sessions kept for one owner, the oldest going first, so
 * that somebody who logs in and out all day does not fill the disk. One
 * without an owner counts against the user that its id names.
 */
export const PREVIOUS_PER_OWNER = 20;

const SECONDS_PER_DAY = 86_400;

/** What a screen shows, and what scrolled off it. */
export interface KeptScreen {
  ansi: string;
  cols: number;
  rows: number;
  scrollback: readonly string[];
}

/** What may change of a previous session. */
export type PreviousChanges = Partial<Pick<SessionDefinition, "owner" | "visibility">>;

/** The changed session was not written; the file and the listing are as they were. The log says why. */
export class NotSavedError extends Error {}

export interface CaptureStateOptions {
  directory: string;
  /** Whether live sessions are written down. */
  persist: boolean;
  /** 0 for no previous sessions. */
  keepDays: number;
  scrollbackLines: number;
  /** Wall seconds. */
  now: () => number;
  logger?: Logger | undefined;
}

/** What is kept of a session while it exists. */
interface Kept {
  record: CaptureRecord;
  /** Its writes, one after another. */
  writes: Promise<void>;
  /** The screen from before a restart, until the first connector is given it. */
  toRestore: CaptureRecord["screen"];
}

/** Whose previous sessions one counts among. An owner is never the PAM user of the same name. */
function bucketOf({ definition: { owner, tenant_id: tenant, session_id: id } }: CaptureRecord): string {
  return JSON.stringify(owner === null ? [tenant, null, pamUserOf(id)] : [tenant, owner]);
}

function newestFirst(a: CaptureRecord, b: CaptureRecord): number {
  const later = Number(b.endedAt) - Number(a.endedAt);
  // Two that ended together go by their ids, so that every implementation drops the same.
  return later !== 0 ? later : a.definition.session_id < b.definition.session_id ? -1 : 1;
}

/** A record as a listing holds it: how large its screen was, and what it showed only in the file. */
const withoutScreen = (record: CaptureRecord): CaptureRecord => ({
  ...record,
  screen: record.screen && { ...record.screen, ansi: "" },
  scrollback: [],
});

export class CaptureStateStore {
  readonly #options: CaptureStateOptions;
  readonly #live: string;
  readonly #previousDirectory: string;
  readonly #logger: Logger;
  readonly #kept = new Map<string, Kept>();
  #previous = new Map<string, CaptureRecord>();
  /** The changes of previous sessions, one after another. */
  #changes: Promise<unknown> = Promise.resolve();
  /** How many rows each connector is to keep. */
  readonly scrollbackLines: number;

  constructor(options: CaptureStateOptions) {
    this.#options = options;
    this.#live = join(options.directory, "live");
    this.#previousDirectory = join(options.directory, "previous");
    this.#logger = options.logger ?? getLogger("provide.uterm.server.capture_state");
    this.scrollbackLines = options.keepDays > 0 ? options.scrollbackLines : 0;
  }

  get persists(): boolean {
    return this.#options.persist;
  }

  get keepsPrevious(): boolean {
    return this.#options.keepDays > 0;
  }

  /** What is kept of a session, which begins here for one that PAM told of. */
  #keep(definition: SessionDefinition): Kept | undefined {
    const { session_id: sessionId, connector_type: type } = definition;
    const before = this.#kept.get(sessionId);
    if (before !== undefined || type !== "pty_capture" || loginOf(sessionId) === undefined) {
      return before;
    }
    const kept: Kept = {
      record: {
        definition: keptDefinition(definition),
        recordingInstance: randomBytes(16).toString("hex"),
        screen: undefined,
        scrollback: [],
        savedAt: 0,
        endedAt: undefined,
      },
      writes: Promise.resolve(),
      toRestore: undefined,
    };
    this.#kept.set(sessionId, kept);
    return kept;
  }

  /** Begin to keep a session, if it is one that is kept, and write it down. */
  async begin(definition: SessionDefinition): Promise<void> {
    if (this.#keep(definition) !== undefined) {
      await this.saveDefinition(definition);
    }
  }

  /** Go on keeping a session that was read from its file. */
  adopt(record: CaptureRecord): void {
    this.#kept.set(record.definition.session_id, { record, writes: Promise.resolve(), toRestore: record.screen });
  }

  /** Whether a session is one of those kept. */
  has(sessionId: string): boolean {
    return this.#kept.has(sessionId);
  }

  /** What a session's recordings are known by to their store, before and after a restart. */
  recordingInstance(sessionId: string): string | undefined {
    return this.#kept.get(sessionId)?.record.recordingInstance;
  }

  /** The rows a session's next connector begins with, and the screen, if the server was restarted since. */
  before(sessionId: string): { scrollback: readonly string[]; screen: CaptureRecord["screen"] } {
    const kept = this.#kept.get(sessionId);
    return { scrollback: kept?.record.scrollback ?? [], screen: kept?.toRestore };
  }

  /** A connector that has been given the screen is up: the next one draws its own. */
  restored(sessionId: string): void {
    const kept = this.#kept.get(sessionId);
    if (kept !== undefined) {
      kept.toRestore = undefined;
    }
  }

  /** Write down what a session is, now that it has changed. */
  async saveDefinition(definition: SessionDefinition): Promise<void> {
    await this.#save(definition.session_id, () => ({ definition: keptDefinition(definition) }));
  }

  /** Keep what a session shows. */
  async saveScreen(sessionId: string, { ansi, cols, rows, scrollback }: KeptScreen): Promise<void> {
    await this.#save(sessionId, () => ({
      screen: { ansi, cols, rows },
      scrollback: this.scrollbackLines > 0 ? scrollback.slice(-this.scrollbackLines) : [],
      savedAt: this.#options.now(),
    }));
  }

  async #save(sessionId: string, change: () => Partial<CaptureRecord>): Promise<void> {
    const kept = this.#kept.get(sessionId);
    if (kept === undefined) {
      return;
    }
    kept.record = { ...kept.record, ...change() };
    if (this.persists) {
      // What is written is what there is by then, so no write puts back an older state.
      kept.writes = kept.writes.then(() => this.#write(this.#live, kept.record)).then(() => undefined);
      await kept.writes;
    }
  }

  /**
   * Write a record. One that cannot be written costs a restart its copy of the
   * session and never the session, so that is logged.
   *
   * @returns Whether it was written.
   */
  async #write(directory: string, record: CaptureRecord): Promise<boolean> {
    const { session_id: sessionId } = record.definition;
    try {
      const content = encodeRecord(record);
      makePrivateDirectory(this.#options.directory);
      makePrivateDirectory(directory);
      await writePrivateFile(directory, `${sessionId}.json`, content);
      return true;
    } catch (error) {
      const why = error instanceof RecordError ? error.message : errnoName(error);
      this.#logger.warn({ session_id: sessionId, error: why }, "capture_state_write_failed");
      return false;
    }
  }

  /** A session is gone: keep what it leaves, or forget it. */
  async end(sessionId: string): Promise<void> {
    const kept = this.#kept.get(sessionId);
    if (kept !== undefined) {
      this.#kept.delete(sessionId);
      await kept.writes;
      await this.#end(kept.record, this.#options.now());
    }
  }

  /** A login that was gone at the start had ended, at the latest, when its screen was last saved. */
  async endRecord(record: CaptureRecord): Promise<void> {
    await this.#end(record, record.savedAt);
  }

  async #end(record: CaptureRecord, endedAt: number): Promise<void> {
    // Nothing is written only to be dropped again, nor for a session that showed nothing.
    if (this.keepsPrevious && record.screen !== undefined && endedAt >= this.#cutoff()) {
      const ended = { ...record, endedAt };
      if (await this.#write(this.#previousDirectory, ended)) {
        this.#previous.set(ended.definition.session_id, withoutScreen(ended));
        this.#pruneBucket(bucketOf(ended));
      }
    }
    this.#removeFile(this.#live, `${record.definition.session_id}.json`);
  }

  /** One that is not there is gone already, and one that stays is read again at the next start. */
  #removeFile(directory: string, name: string): void {
    try {
      rmSync(join(directory, name), { force: true });
    } catch (error) {
      this.#logger.warn({ path: join(directory, name), error: errnoName(error) }, "capture_state_remove_failed");
    }
  }

  /** The names in a directory, in order. None in one that will not do, which is logged. */
  #namesIn(directory: string): string[] {
    try {
      return isPrivateDirectory(directory) ? readdirSync(directory).sort() : [];
    } catch (error) {
      const why = error instanceof RecordError ? error.message : `cannot list: ${errnoName(error)}`;
      this.#logger.warn({ path: directory, error: why }, "capture_state_dir_ignored");
      return [];
    }
  }

  async #read(directory: string, sessionId: string, kind: RecordKind): Promise<CaptureRecord | undefined> {
    const path = join(directory, `${sessionId}.json`);
    try {
      const { record, ignoredKeys } = parseRecord(await readPrivateFile(path), sessionId, kind);
      if (ignoredKeys.length > 0) {
        // A newer build of the same format wrote it, which is no fault.
        this.#logger.info({ path, keys: ignoredKeys }, "capture_state_keys_ignored");
      }
      return record;
    } catch (error) {
      this.#logger.warn({ path, error: (error as Error).message }, "capture_state_file_ignored");
      return undefined;
    }
  }

  async #load(directory: string, kind: RecordKind): Promise<CaptureRecord[]> {
    const records: CaptureRecord[] = [];
    for (const name of this.#namesIn(directory)) {
      if (name.startsWith(TEMPORARY_PREFIX)) {
        // Left by a write that the process did not live to finish.
        this.#removeFile(directory, name);
      } else if (name.endsWith(".json")) {
        const record = await this.#read(directory, name.slice(0, -".json".length), kind);
        records.push(...(record === undefined ? [] : [record]));
      }
    }
    return records;
  }

  /** Every session there was when the server stopped. A file that will not do is passed over. */
  loadLive(): Promise<CaptureRecord[]> {
    return this.#load(this.#live, "live");
  }

  /** Read what the sessions that ended have left. */
  async loadPrevious(): Promise<void> {
    const records = await this.#load(this.#previousDirectory, "previous");
    this.#previous = new Map(records.map((record) => [record.definition.session_id, withoutScreen(record)]));
    this.prune();
  }

  /** The time before which a session ended too long ago to be kept. */
  #cutoff(): number {
    return this.#options.now() - this.#options.keepDays * SECONDS_PER_DAY;
  }

  /** Remove what ended too long ago, and what is too many for its owner. */
  prune(): void {
    const cutoff = this.#cutoff();
    for (const [sessionId, { endedAt }] of [...this.#previous]) {
      if (Number(endedAt) < cutoff) {
        this.#drop(sessionId);
      }
    }
    for (const bucket of new Set([...this.#previous.values()].map(bucketOf))) {
      this.#pruneBucket(bucket);
    }
  }

  #pruneBucket(bucket: string): void {
    const own = this.previousSessions().filter((record) => bucketOf(record) === bucket);
    for (const { definition } of own.slice(PREVIOUS_PER_OWNER)) {
      this.#drop(definition.session_id);
    }
  }

  #drop(sessionId: string): void {
    this.#previous.delete(sessionId);
    this.#removeFile(this.#previousDirectory, `${sessionId}.json`);
  }

  /** What sessions left, the one that ended last first, without their screens. */
  previousSessions(): CaptureRecord[] {
    return [...this.#previous.values()].sort(newestFirst);
  }

  /** What is listed of one of them. */
  previousSummary(sessionId: string): CaptureRecord | undefined {
    return this.#previous.get(sessionId);
  }

  /** One of them with its screen, or nothing when its file will not do. */
  async previousSession(sessionId: string): Promise<CaptureRecord | undefined> {
    return this.#previous.has(sessionId) ? this.#read(this.#previousDirectory, sessionId, "previous") : undefined;
  }

  /**
   * Change whose a previous session is, or who may see it.
   *
   * @returns It as it is listed then, or nothing when there is none: its file
   *   is gone or will not do, or its new owner has too many that are newer.
   * @throws {NotSavedError} When it could not be written.
   */
  updatePrevious(sessionId: string, changes: PreviousChanges): Promise<CaptureRecord | undefined> {
    const changed = this.#changes.then(() => this.#updatePrevious(sessionId, changes));
    this.#changes = changed.catch(() => undefined);
    return changed;
  }

  async #updatePrevious(sessionId: string, changes: PreviousChanges): Promise<CaptureRecord | undefined> {
    const record = await this.previousSession(sessionId);
    if (record === undefined) {
      // Nobody can read it any more, so it is not listed either.
      this.#previous.delete(sessionId);
      return undefined;
    }
    const definition: KeptDefinition = { ...record.definition, ...changes };
    const changed = { ...record, definition };
    if (!(await this.#write(this.#previousDirectory, changed))) {
      throw new NotSavedError("previous session not saved");
    }
    this.#previous.set(sessionId, withoutScreen(changed));
    this.#pruneBucket(bucketOf(changed));
    return this.previousSummary(sessionId);
  }
}
