//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Writing the audit log: one record per line, each on disk before the next.
 *
 * Port of `AuditChain` of the Python module `provide.uterm.server.audit_chain`.
 * One record that does not verify breaks the log for good, and a detail may come
 * out of a request. So a record is hashed as whoever reads its line will find it,
 * and one that was not written whole is taken back before the next is written.
 */

import { closeSync, fchmodSync, fstatSync, fsyncSync, ftruncateSync, openSync, readFileSync, writeSync } from "node:fs";
import { asPyFloat, PyInt, pyJsonDumps } from "../pycompat/index.ts";
import { type AuditRecord, canonicalPayload, computeRecordHash, GENESIS_HASH, readRecord } from "./chain.ts";
import { type AuditHead, type ResumedLog, resumeAuditLog } from "./startup.ts";

/** What is recorded. The detail holds no secret. */
export interface AuditEvent {
  /** What was done, such as `session.create`. */
  action: string;
  /** Who did it. */
  principal?: string | undefined;
  /** The session it was done to, if any. */
  sessionId?: string | undefined;
  /** Where the request came from. */
  sourceIp?: string | undefined;
  /** Whatever else is worth knowing. */
  detail?: Readonly<Record<string, unknown>> | undefined;
}

/** What a record needs of its file, as `node:fs` has it. */
export interface LogFile {
  size(): number;
  write(data: Uint8Array): number;
  sync(): void;
  cut(size: number): void;
  close(): void;
}

/** How to write a log. */
export interface AuditChainOptions {
  /** What the next record follows. */
  head?: AuditHead | undefined;
  /** Wall-clock seconds. */
  now?: (() => number) | undefined;
  /** Monotonic nanoseconds. */
  mono?: (() => bigint) | undefined;
  /** The longest line written, in bytes: {@link MAX_AUDIT_LINE_BYTES}. */
  maxLineBytes?: number | undefined;
  /** Opens the file for one record. */
  open?: ((path: string) => LogFile) | undefined;
}

/**
 * The longest line written, in bytes.
 *
 * No reader has to take a longer one, and one that does not could not verify
 * any record behind it.
 */
export const MAX_AUDIT_LINE_BYTES = 16 * 1024 * 1024;

const LONE_SURROGATES = /\p{Cs}/gu;
const WIRE = { sortKeys: false, ensureAscii: false } as const;

/** Open a log to append to it, for its owner's eyes alone. */
export function openLog(path: string): LogFile {
  const fd = openSync(path, "a", 0o600);
  // It may have been there with looser permissions.
  fchmodSync(fd, 0o600);
  return {
    size: () => fstatSync(fd).size,
    write: (data) => writeSync(fd, data),
    sync: () => fsyncSync(fd),
    cut: (size) => ftruncateSync(fd, size),
    close: () => closeSync(fd),
  };
}

/** A record completed with its hash, as it is read back; nothing when no reader would find it whole. */
function sealed(fields: AuditRecord, most: number): { line: string; hash: string } | undefined {
  let read: AuditRecord | undefined;
  try {
    read = readRecord(pyJsonDumps(fields, { ...WIRE, allowNan: false }).replace(LONE_SURROGATES, "\ufffd"));
  } catch {
    // It has no JSON form, or nests too deep to be given one.
  }
  if (read === undefined) {
    return undefined;
  }
  const hash = computeRecordHash(canonicalPayload(read));
  const line = `${pyJsonDumps({ ...read, record_hash: hash }, WIRE)}\n`;
  return Buffer.byteLength(line) > most ? undefined : { line, hash };
}

/** A detail that no record can hold, as text. */
function textOf(detail: AuditEvent["detail"], most: number): string {
  try {
    const text = pyJsonDumps(detail, { sortKeys: false });
    return text.length > most / 2 ? "it is too long" : text;
  } catch {
    return "it has no JSON form";
  }
}

/** An append-only, hash-chained log in a file. There must be one writer to a file. */
export class AuditChain {
  readonly #path: string;
  readonly #now: () => number;
  readonly #mono: () => bigint;
  readonly #open: (path: string) => LogFile;
  readonly #most: number;
  #head: AuditHead;
  /** Where the whole records end, if a part of one is behind them. */
  #tornAt: number | undefined;
  /** Whether the last line has no end yet, so that the next record would go on with it. */
  #lacksLineEnd = false;

  constructor(path: string, options: AuditChainOptions = {}) {
    this.#path = path;
    this.#head = options.head ?? [0, GENESIS_HASH];
    this.#now = options.now ?? (() => Date.now() / 1000);
    this.#mono = options.mono ?? (() => process.hrtime.bigint());
    this.#open = options.open ?? openLog;
    this.#most = options.maxLineBytes ?? MAX_AUDIT_LINE_BYTES;
  }

  /**
   * Go on with the log at `path`, or begin it.
   *
   * What is wrong with its end is mended with the first record that is written.
   *
   * @param remembered The head that was kept apart from the log, if one was.
   * @throws {Error} When the file is there and cannot be read.
   */
  static resume(
    path: string,
    remembered: AuditHead | undefined,
    options: Omit<AuditChainOptions, "head"> = {},
  ): { chain: AuditChain } & Pick<ResumedLog, "alarm" | "ahead" | "torn"> {
    let contents: Buffer | undefined;
    try {
      contents = readFileSync(path);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
        throw error;
      }
    }
    const { head, alarm, ahead, torn, needsLineEnd } = resumeAuditLog(contents, remembered);
    const chain = new AuditChain(path, { ...options, head });
    chain.#tornAt = torn && (contents as Buffer).length - torn.length;
    chain.#lacksLineEnd = needsLineEnd;
    return { chain, alarm, ahead, torn };
  }

  /** The number and hash of the last record. */
  get head(): AuditHead {
    return this.#head;
  }

  /**
   * Append a record. When this returns it is on disk.
   *
   * @throws {Error} When it is not. The chain is whole without it.
   */
  append(event: AuditEvent): void {
    const [last, previous] = this.#head;
    const fields = (detail: AuditEvent["detail"]): AuditRecord => ({
      seq: last + 1,
      ts: asPyFloat(this.#now()),
      mono_ns: new PyInt(String(this.#mono())),
      action: event.action,
      principal: event.principal ?? "",
      session_id: event.sessionId ?? "",
      source_ip: event.sourceIp ?? "",
      detail,
      prev_hash: previous,
    });
    const detail = event.detail ?? {};
    const record =
      sealed(fields(detail), this.#most) ?? sealed(fields({ unrepresentable: textOf(detail, this.#most) }), this.#most);
    if (record === undefined) {
      throw new RangeError("the record is too long for a line");
    }
    this.#write(Buffer.from(this.#lacksLineEnd ? `\n${record.line}` : record.line));
    this.#lacksLineEnd = false;
    this.#head = [last + 1, record.hash];
  }

  /**
   * Behind half a line no record could be read, so one that was not written
   * whole is taken back; until it is, nothing is written.
   */
  #write(line: Uint8Array): void {
    const file = this.#open(this.#path);
    try {
      // Another file may be there by now, which must not become longer.
      if (this.#tornAt !== undefined && file.size() > this.#tornAt) {
        file.cut(this.#tornAt);
      }
      this.#tornAt = undefined;
      const whole = file.size();
      try {
        for (let written = 0; written < line.length; ) {
          written += file.write(line.subarray(written));
        }
        file.sync();
      } catch (error) {
        this.#tornAt = whole;
        file.cut(whole);
        this.#tornAt = undefined;
        throw error;
      }
    } finally {
      file.close();
    }
  }
}
