//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a gateway and the terminal server upstream of it say to each other. */

import type { ColorMode } from "../colors/index.ts";
import { ControlFrameDecoder, encodeControlFrame } from "../control-channel/index.ts";
import { makeResume } from "../ctrlmsg/index.ts";
import { encodeCp437 } from "../screen/index.ts";

/**
 * What the text of an upstream message is.
 *
 * `latin-1` for one that passes bytes through, each as the character of the
 * same value. The others for one that sends real text: what the terminal of the
 * client decodes with.
 */
export type TextEncoding = "latin-1" | "cp437" | "utf-8";

/** The longest token and redirect target that are taken. */
const MAX_FIELD_LENGTH = 8192;

/** What a session is claimed again with. Whoever holds it has the session. */
export interface ResumeToken {
  token: string;
  playerId?: number | undefined;
}

/** One thing the upstream said. */
export type UpstreamEvent =
  | { type: "data"; bytes: Uint8Array }
  | { type: "token"; token: ResumeToken }
  | { type: "resumed" }
  | { type: "resume_failed" }
  | { type: "redirect"; path: string };

/** `text` as the client's terminal reads it, with `?` for what it cannot show. */
function encodeText(text: string, encoding: TextEncoding): Uint8Array {
  switch (encoding) {
    case "utf-8":
      return Buffer.from(text, "utf8");
    case "cp437":
      return encodeCp437(text);
    default:
      return Buffer.from(text.replace(/[\u{100}-\u{10ffff}]/gu, "?"), "latin1");
  }
}

/** What a control frame means to a gateway. Most mean nothing to it. */
function eventsOf(frame: Record<string, unknown>): UpstreamEvent[] {
  switch (frame.type) {
    case "session_token": {
      const token = typeof frame.token === "number" ? String(frame.token) : frame.token;
      if (typeof token !== "string" || token === "" || token.length > MAX_FIELD_LENGTH) {
        return [];
      }
      const playerId = Number.isSafeInteger(frame.player_id) ? (frame.player_id as number) : undefined;
      return [{ type: "token", token: { token, playerId } }];
    }
    case "resume_ok":
      return [{ type: "resumed" }];
    case "resume_failed":
      return [{ type: "resume_failed" }];
    case "redirect":
      return typeof frame.path === "string" && frame.path !== "" ? [{ type: "redirect", path: frame.path }] : [];
    default:
      return [];
  }
}

/** Reads the messages of one WebSocket. */
export class UpstreamDecoder {
  readonly #decoder = new ControlFrameDecoder();
  readonly #encoding: TextEncoding;

  constructor(encoding: TextEncoding) {
    this.#encoding = encoding;
  }

  /**
   * What `message` says. Bytes are terminal output as they are.
   *
   * @throws {ControlFrameProtocolError} When it is malformed. The next one can
   *   still be read.
   */
  read(message: string | Uint8Array): UpstreamEvent[] {
    if (typeof message !== "string") {
      return [{ type: "data", bytes: message }];
    }
    return this.#decoder
      .feed(message)
      .flatMap((chunk) =>
        chunk.kind === "data"
          ? [{ type: "data" as const, bytes: encodeText(chunk.data, this.#encoding) }]
          : eventsOf(chunk.control),
      );
  }
}

/** Says that redirects are followed here. What a transport can do, never what an application is. */
const HELLO = encodeControlFrame({ type: "hello", v: 1, features: ["supports_redirect"] });

/** What every WebSocket begins with: who the client is, which session is its own, and what is spoken here. */
export function openingFrames(identity: Record<string, unknown> | undefined, held: ResumeToken | undefined): string[] {
  return [
    ...(identity === undefined ? [] : [encodeControlFrame(identity)]),
    ...(held === undefined ? [] : [encodeControlFrame(makeResume(held.token, held.playerId))]),
    HELLO,
  ];
}

/**
 * Where a redirect to `path` leads: the origin of `current`, and no other.
 *
 * Nothing for whatever is not a path there: a relative one, one that names a
 * host, or a whole URL.
 */
export function applyRedirect(current: string, path: string): string | undefined {
  if (!path.startsWith("/") || path.startsWith("//") || path.includes("://") || path.length > MAX_FIELD_LENGTH) {
    return undefined;
  }
  // The path begins with one slash, so whatever is in it, the host stays as it is.
  const target = `${/^[^:]*:\/\/[^/?#]*/.exec(current)}${path}`;
  // A fragment is never sent, and no WebSocket is opened to a URL with one.
  return URL.canParse(target) && !target.includes("#") ? target : undefined;
}

/** `url`, saying which colours the client's terminal shows. */
export function withColormode(url: string, mode: string | undefined): string {
  return mode === undefined ? url : `${url}${url.includes("?") ? "&" : "?"}colormode=${mode}`;
}

/** `raw` with the line ends a telnet client expects. */
export function telnetLineEnds(raw: Uint8Array): Uint8Array {
  return Buffer.from(Buffer.from(raw).toString("latin1").replace(/\r?\n/g, "\r\n"), "latin1");
}

/** The modes there are, as the command line names them. */
export const COLOR_MODES: readonly ColorMode[] = ["passthrough", "256", "16"];
