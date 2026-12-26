//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Asking a server for a tunnel.
 *
 * Port of `_create_tunnel` in the Python modules `provide.uterm.cli.share`,
 * `.tunnel` and `.inspect`.
 */

import { parseJson } from "../control-channel/index.ts";

/** What is asked for. */
export interface TunnelRequest {
  /** The server's own URL. */
  server: string;
  kind: "terminal" | "tcp" | "http";
  displayName: string;
  /** The port that is forwarded, when it is one that is. */
  localPort?: number | undefined;
  /** The bearer token of whoever asks. */
  token?: string | undefined;
  /** Which command asks. */
  userAgent: string;
}

/** An answer, or what is quoted of a refusal, has at most this many bytes. */
const MAX_ANSWER_BYTES = 64 * 1024;

/** Characters of a refusal that are shown. */
const MAX_DETAIL = 2048;

const REQUEST_TIMEOUT_MS = 30_000;

/** Everything a terminal acts on instead of showing it. */
const CONTROLS = /[\x00-\x1f\x7f-\x9f]/g;

/** `text`, which somebody else wrote, as it can be shown on a terminal. */
export function shownOnTerminal(text: string): string {
  return text.replace(CONTROLS, "");
}

/** What `body` says, or nothing when that is more than anybody should say. */
async function textOf(body: AsyncIterable<Uint8Array>): Promise<string | undefined> {
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for await (const chunk of body) {
    size += chunk.length;
    if (size > MAX_ANSWER_BYTES) {
      return undefined;
    }
    text += decoder.decode(chunk, { stream: true });
  }
  return text + decoder.decode();
}

/** `text` as an object, or nothing. */
function objectOf(text: string): Record<string, unknown> | undefined {
  try {
    const parsed = parseJson(text);
    return typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : undefined;
  } catch {
    return undefined;
  }
}

/** The reason that a server gives in `body` for a refusal, as it can be shown; nothing if it gives none. */
export async function reasonOf(body: AsyncIterable<Uint8Array>): Promise<string> {
  const detail = objectOf((await textOf(body)) ?? "")?.detail;
  return typeof detail === "string" ? shownOnTerminal(detail).trim() : "";
}

/** Whether `server` can be asked: a credential in a URL would be lost without a word. */
export function isServerUrl(server: string): boolean {
  const url = URL.canParse(server) ? new URL(server) : undefined;
  return (
    (url?.protocol === "http:" || url?.protocol === "https:") &&
    `${url.username}${url.password}${url.search}${url.hash}` === ""
  );
}

/**
 * Ask for a tunnel, and give what the server says of it.
 *
 * A redirect is an answer like any other that is no tunnel: the token is for
 * this server.
 *
 * @throws {Error} When there is no tunnel. The message never quotes the URL.
 */
export async function createTunnel(request: TunnelRequest, signal: AbortSignal): Promise<Record<string, unknown>> {
  const { server, kind, displayName, localPort, token, userAgent } = request;
  if (!isServerUrl(server)) {
    throw new Error("--server must be an http:// or https:// URL without credentials, query or fragment");
  }
  let status: number;
  let text: string | undefined;
  try {
    const response = await fetch(`${server.replace(/\/+$/, "")}/api/tunnels`, {
      method: "POST",
      redirect: "manual",
      headers: {
        "content-type": "application/json",
        "user-agent": userAgent,
        ...(token === undefined || token === "" ? {} : { authorization: `Bearer ${token}` }),
      },
      body: JSON.stringify({ tunnel_type: kind, display_name: displayName, local_port: localPort }),
      signal: AbortSignal.any([signal, AbortSignal.timeout(REQUEST_TIMEOUT_MS)]),
    });
    status = response.status;
    text = response.body === null ? "" : await textOf(response.body);
  } catch (error) {
    const { message, cause } = error as Error;
    throw new Error(`cannot reach server: ${cause instanceof Error ? cause.message : message}`);
  }
  if (status >= 300) {
    const detail = shownOnTerminal(text ?? "").slice(0, MAX_DETAIL);
    throw new Error(`tunnel creation failed (HTTP ${status}): ${detail}`);
  }
  const answer = objectOf(text ?? "");
  const fields = ["tunnel_id", "session_id", "ws_endpoint", "share_url", "control_url", "worker_token"];
  if (answer === undefined || fields.some((key) => answer[key] != null && typeof answer[key] !== "string")) {
    throw new Error("invalid tunnel response");
  }
  return answer;
}
