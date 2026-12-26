//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the shell's commands ask of the web.
 *
 * Port of `provide.uterm.shell._http`. Every request of `fetch`, `render` and
 * `cast` is made here, and every address is looked at before it is asked, that
 * of a redirect too. Where the shell may go beyond that is for whoever runs it:
 * a {@link Send} of theirs makes each of the requests, and refuses the one that
 * may not be made.
 *
 * Nothing here needs more than the web's own `fetch`, so that a Worker can run
 * the same commands.
 */

export const USER_AGENT = "provide-uterm/1.0";
/** The longest that `fetch` may take, redirects and all, in seconds. */
export const FETCH_TIMEOUT_S = 10;
/** The longest that `render` and `cast` may take to get their file, in seconds. */
export const MEDIA_TIMEOUT_S = 30;
/** The longest picture or recording that is read. */
export const MAX_DOWNLOAD_BYTES = 32 << 20;
/** How many redirects are followed. */
export const MAX_REDIRECTS = 10;

const REDIRECTS: ReadonlySet<number> = new Set([301, 302, 303, 307, 308]);
/** The redirects after which the same request is made again, body and all. */
const SAME_REQUEST: ReadonlySet<number> = new Set([307, 308]);
const METHOD = /^[A-Z0-9!#$%&'*+.^_`|~-]+$/;
const SCHEME = /^https?:/i;
const AUTHORITY = /^https?:\/\/[^/?#\\]/i;

/** What `download` says of a status, where there is a word for it. */
const REASONS: ReadonlyMap<number, string> = new Map([
  [300, "Multiple Choices"],
  [301, "Moved Permanently"],
  [302, "Found"],
  [303, "See Other"],
  [304, "Not Modified"],
  [307, "Temporary Redirect"],
  [308, "Permanent Redirect"],
  [400, "Bad Request"],
  [401, "Unauthorized"],
  [402, "Payment Required"],
  [403, "Forbidden"],
  [404, "Not Found"],
  [405, "Method Not Allowed"],
  [406, "Not Acceptable"],
  [407, "Proxy Authentication Required"],
  [408, "Request Timeout"],
  [409, "Conflict"],
  [410, "Gone"],
  [413, "Content Too Large"],
  [414, "URI Too Long"],
  [421, "Misdirected Request"],
  [429, "Too Many Requests"],
  [431, "Request Header Fields Too Large"],
  [451, "Unavailable For Legal Reasons"],
  [500, "Internal Server Error"],
  [501, "Not Implemented"],
  [502, "Bad Gateway"],
  [503, "Service Unavailable"],
  [504, "Gateway Timeout"],
]);

/** A request that is not made, or whose answer is of no use. Its text is what the user is told. */
export class RequestError extends Error {}

/** One request. */
export interface WebRequest {
  method: string;
  url: string;
  body?: string | undefined;
  /** The most of an answer's body to read. */
  maxBytes: number;
  /** How long it may take, in seconds. {@link signal} ends it when that is over. */
  timeoutS: number;
  signal: AbortSignal;
}

/** What came back: at most as much of the body as was asked for. */
export interface WebAnswer {
  status: number;
  body: Uint8Array;
  /** Whether the body goes on after what was read. */
  more: boolean;
  /** Where a redirect leads, as the answer's header has it: a character for a byte. */
  location?: string | undefined;
}

/** Makes one request. A redirect is an answer, and is not followed. */
export type Send = (request: WebRequest) => Promise<WebAnswer>;

/** What to ask for. */
export interface Asked {
  body?: string | undefined;
  maxBytes: number;
  timeoutS: number;
  /** What makes the requests. The platform's `fetch` unless one is given. */
  send?: Send | undefined;
}

/** `url`, if the shell may ask it. */
function allowed(url: string): string {
  if (!SCHEME.test(url)) {
    throw new RequestError("unsupported URL scheme (use http:// or https://)");
  }
  // Before the platform's parser, which finds a host in the path of `http:///x`.
  if (!AUTHORITY.test(url)) {
    throw new RequestError("invalid URL: it names no host");
  }
  if (!URL.canParse(url)) {
    throw new RequestError("invalid URL");
  }
  return url;
}

/** Where a redirect of `url` leads. */
function redirected(url: string, location: string): string {
  // The header's bytes, and not the characters the platform makes of them.
  const written = location.replace(
    /[^!-~]/g,
    (byte) => `%${byte.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")}`,
  );
  // One that is no URL is told apart when it is asked.
  return URL.canParse(written, url) ? new URL(written, url).href : written;
}

/** Ask `url`, and whatever it redirects to. */
async function follow(method: string, url: string, asked: Asked, signal: AbortSignal): Promise<WebAnswer> {
  const { maxBytes, timeoutS, send = sendByFetch } = asked;
  let next: Pick<WebRequest, "method" | "url" | "body"> = { method, url, body: asked.body };
  for (let made = 0; made <= MAX_REDIRECTS; made += 1) {
    const answer = await send({ ...next, url: allowed(next.url), maxBytes, timeoutS, signal });
    if (!REDIRECTS.has(answer.status) || !answer.location) {
      return answer;
    }
    const target = redirected(next.url, answer.location);
    next = SAME_REQUEST.has(answer.status)
      ? { ...next, url: target }
      : { method: next.method === "HEAD" ? "HEAD" : "GET", url: target };
  }
  throw new RequestError("too many redirects");
}

/**
 * Ask `url`, and whatever it redirects to, for at most `maxBytes`.
 *
 * @throws {RequestError} When it may not be asked, or there is no answer in time.
 */
export async function request(method: string, url: string, asked: Asked): Promise<WebAnswer> {
  if (!METHOD.test(method)) {
    throw new RequestError(`invalid method: ${method}`);
  }
  const over = new AbortController();
  const late = new RequestError("timed out");
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(late);
      over.abort(late);
    }, asked.timeoutS * 1000);
  });
  try {
    return await Promise.race([follow(method, url, asked, over.signal), timeout]);
  } finally {
    clearTimeout(timer);
  }
}

/** The whole of a picture or a recording. */
export async function download(url: string, send?: Send): Promise<Uint8Array> {
  const answer = await request("GET", url, { maxBytes: MAX_DOWNLOAD_BYTES, timeoutS: MEDIA_TIMEOUT_S, send });
  if (answer.status < 200 || answer.status >= 300) {
    const reason = REASONS.get(answer.status);
    throw new RequestError(`HTTP Error ${answer.status}${reason === undefined ? "" : `: ${reason}`}`);
  }
  if (answer.more) {
    throw new RequestError(`longer than ${MAX_DOWNLOAD_BYTES >> 20} MiB`);
  }
  return answer.body;
}

/** At most `maxBytes` of a body, and whether it goes on. */
async function readUpTo(
  body: ReadableStream<Uint8Array> | null,
  maxBytes: number,
): Promise<{ body: Uint8Array; more: boolean }> {
  if (body === null) {
    return { body: new Uint8Array(0), more: false };
  }
  const read = new Uint8Array(maxBytes);
  const reader = body.getReader();
  let length = 0;
  for (let part = await reader.read(); part.value !== undefined; part = await reader.read()) {
    const room = maxBytes - length;
    read.set(part.value.subarray(0, room), length);
    length += Math.min(part.value.length, room);
    if (part.value.length > room) {
      await reader.cancel();
      return { body: read, more: true };
    }
  }
  return { body: read.slice(0, length), more: false };
}

/** The way of a shell that goes wherever it is told: the platform's `fetch`. */
export const sendByFetch: Send = async ({ method, url, body, maxBytes, signal }) => {
  try {
    const response = await fetch(url, {
      method,
      redirect: "manual",
      headers: { "User-Agent": USER_AGENT },
      signal,
      ...(body === undefined ? {} : { body }),
    });
    const location = response.headers.get("location") ?? undefined;
    return { status: response.status, location, ...(await readUpTo(response.body, maxBytes)) };
  } catch (error) {
    // The platform says no more than that it failed, and why in the cause.
    const { cause, message } = error as Error;
    throw new RequestError(cause instanceof Error && cause.message !== "" ? cause.message : message);
  }
};
