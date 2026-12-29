//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Types and codec for the inline control channel framing used by ProvideHijack. */

// ── Public types ──────────────────────────────────────────────────────────────

export interface HijackConfig {
  wsUrl?: string;
  workerId?: string;
  wsPathPrefix?: string;
  authToken?: string;
  title?: string | null;
  showInput?: boolean;
  showAnalysis?: boolean;
  heartbeatInterval?: number;
  mobileKeys?: boolean;
  role?: string;
  onResize?: (cols: number, rows: number) => void;
  /** Called for presence messages (presence_sync, presence_update, presence_leave, control_transfer). */
  onPresenceMessage?: (msg: Record<string, unknown>) => void;
  approvalUxMode?: "modal" | "statusbar" | "auto";
}

/** Resolved config after defaults are merged in. */
export interface ResolvedConfig {
  wsUrl: string | undefined;
  workerId: string | undefined;
  wsPathPrefix: string;
  authToken: string | undefined;
  title: string | null | undefined;
  showInput: boolean;
  showAnalysis: boolean;
  heartbeatInterval: number;
  mobileKeys: boolean;
  role: string | undefined;
  onResize: ((cols: number, rows: number) => void) | undefined;
  onPresenceMessage: ((msg: Record<string, unknown>) => void) | undefined;
  approvalUxMode: "modal" | "statusbar" | "auto";
}

export type HijackAction = "acquire" | "heartbeat" | "release" | "step";

export interface StreamDataFrame {
  type: "data";
  data: string;
}

export interface StreamControlFrame {
  type: "control";
  control: Record<string, unknown>;
}

export type StreamFrame = StreamDataFrame | StreamControlFrame;

/** Minimal interface for xterm.js Terminal (loaded via CDN). */
export interface XTerminal {
  scrollToLine?(line: number): void;
  readonly cols: number;
  readonly rows: number;
  readonly options: { fontFamily: string };
  write(data: string): void;
  reset(): void;
  dispose(): void;
  open(el: HTMLElement): void;
  focus(): void;
  onData(callback: (data: string) => void): { dispose(): void };
  onScroll(callback: (viewportY: number) => void): { dispose(): void };
  loadAddon(addon: FitAddonInstance): void;
  readonly buffer: { readonly active: { readonly length: number } };
}

export interface FitAddonInstance {
  fit(): void;
}

// ── Constants ─────────────────────────────────────────────────────────────────

export const _RECONNECT_ANIM_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
export const _DLE = "\x10";
export const _STX = "\x02";
// Lowercase only: for a field of exactly eight zero-padded digits this is
// the same test as comparing against the canonical `n.toString(16)` form,
// which is what every encoder emits and what isControlFrame() checks.
// Accepting A-F here made "0000001F" a frame to the decoder and terminal
// data to the predicate. Pinned as CCF-REG-0006 in the shared fuzz corpus.
const _CONTROL_LEN_RE = /^[0-9a-f]{8}$/;
const _TEXT_ENCODER = new TextEncoder();
const _DEFAULT_MAX_CONTROL_BYTES = 1024 * 1024;
const _DEFAULT_MAX_BUFFER_BYTES = 10 * 1024 * 1024;
const _DEFAULT_MAX_CONTROL_DEPTH = 32;

export function utf8ByteLength(value: string): number {
  return _TEXT_ENCODER.encode(value).byteLength;
}

function checkJsonDepth(value: unknown, maxDepth: number): void {
  const stack: Array<{ node: unknown; depth: number }> = [{ node: value, depth: 1 }];
  while (stack.length > 0) {
    const entry = stack.pop() as { node: unknown; depth: number };
    if (entry.depth > maxDepth) {
      throw new Error(`control payload nests deeper than ${maxDepth}`);
    }
    if (Array.isArray(entry.node)) {
      for (const child of entry.node) {
        if (typeof child === "object" && child !== null) {
          stack.push({ node: child, depth: entry.depth + 1 });
        }
      }
      continue;
    }
    if (typeof entry.node !== "object" || entry.node === null) {
      continue;
    }
    for (const child of Object.values(entry.node)) {
      if (typeof child === "object" && child !== null) {
        stack.push({ node: child, depth: entry.depth + 1 });
      }
    }
  }
}

function utf8PayloadEnd(raw: string, start: number, payloadBytes: number): number | null {
  let byteCount = 0;
  let cursor = start;
  while (cursor < raw.length && byteCount < payloadBytes) {
    const codePoint = raw.codePointAt(cursor);
    if (codePoint === undefined) break;
    const char = String.fromCodePoint(codePoint);
    byteCount += utf8ByteLength(char);
    cursor += char.length;
    if (byteCount > payloadBytes) {
      throw new Error("invalid control payload length");
    }
  }
  return byteCount === payloadBytes ? cursor : null;
}

// ── Encode helpers ────────────────────────────────────────────────────────────

export function encodeDataFrame(data: unknown): string {
  return String(data ?? "")
    .split(_DLE)
    .join(_DLE + _DLE);
}

export function encodeControlFrame(payload: Record<string, unknown>): string {
  const json = JSON.stringify(payload);
  return `${_DLE}${_STX}${utf8ByteLength(json).toString(16).padStart(8, "0")}:${json}`;
}

export function encodeWsFrame(payload: Record<string, unknown>): string {
  const frameType = payload.type;
  if (frameType === "input" || frameType === "term") {
    return encodeDataFrame(payload.data ?? "");
  }
  return encodeControlFrame(payload);
}

// ── Control stream decoder ────────────────────────────────────────────────────

export class ControlChannelDecoder {
  private _buffer = "";
  private readonly _maxControlBytes: number;
  private readonly _maxBufferBytes: number;
  private readonly _maxFrameDepth: number;

  constructor(
    maxControlBytes = _DEFAULT_MAX_CONTROL_BYTES,
    maxBufferBytes = _DEFAULT_MAX_BUFFER_BYTES,
    maxFrameDepth = _DEFAULT_MAX_CONTROL_DEPTH,
  ) {
    this._maxControlBytes = maxControlBytes;
    this._maxBufferBytes = maxBufferBytes;
    this._maxFrameDepth = maxFrameDepth;
  }

  reset(): void {
    this._buffer = "";
  }

  feed(chunk: string): StreamFrame[] {
    this._buffer += String(chunk ?? "");
    if (utf8ByteLength(this._buffer) > this._maxBufferBytes) {
      this._buffer = "";
      throw new Error("control channel buffer overflow");
    }
    const frames: StreamFrame[] = [];
    let cursor = 0;
    let text = "";

    while (cursor < this._buffer.length) {
      const ch = this._buffer[cursor] as string;
      if (ch !== _DLE) {
        text += ch;
        cursor += 1;
        continue;
      }
      if (cursor + 1 >= this._buffer.length) {
        break;
      }
      const marker = this._buffer[cursor + 1] as string;
      if (marker === _DLE) {
        text += _DLE;
        cursor += 2;
        continue;
      }
      if (marker !== _STX) {
        throw new Error("invalid control channel prefix");
      }
      if (text) {
        frames.push({ type: "data", data: text });
        text = "";
      }
      if (cursor + 11 > this._buffer.length) {
        break;
      }
      const header = this._buffer.slice(cursor + 2, cursor + 10);
      if (!_CONTROL_LEN_RE.test(header)) {
        throw new Error("invalid control channel length");
      }
      if (this._buffer[cursor + 10] !== ":") {
        throw new Error("invalid control channel separator");
      }
      const payloadLength = Number.parseInt(header, 16);
      if (!Number.isFinite(payloadLength) || payloadLength > this._maxControlBytes) {
        throw new Error("control payload too large");
      }
      const payloadStart = cursor + 11;
      const payloadEnd = utf8PayloadEnd(this._buffer, payloadStart, payloadLength);
      if (payloadEnd === null) {
        break;
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(this._buffer.slice(payloadStart, payloadEnd)) as unknown;
      } catch {
        throw new Error("invalid control payload");
      }
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        throw new Error("control payload must be an object");
      }
      checkJsonDepth(parsed, this._maxFrameDepth);
      frames.push({ type: "control", control: parsed as Record<string, unknown> });
      cursor = payloadEnd;
    }

    if (cursor === this._buffer.length) {
      if (text) {
        frames.push({ type: "data", data: text });
      }
      this._buffer = "";
    } else {
      this._buffer = text + this._buffer.slice(cursor);
    }
    return frames;
  }
}
