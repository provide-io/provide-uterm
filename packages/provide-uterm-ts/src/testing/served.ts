//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A server that is asked in plain requests, by callers whose tokens say who they are. */

import { type BootstrapOptions, type BootstrappedServer, bootstrapServer } from "../server/bootstrap.ts";
import { encodeJwt } from "../serverauth/index.ts";
import { JWT_AUTH, JWT_SECRET } from "./jwt-auth.ts";
import { FakeSocket } from "./socket-harness.ts";

type Document = Record<string, unknown>;

/** The time it is on these servers. */
export const NOW = 1_700_000_000;

/** Who may do everything, some things, and only look. */
export const ADMIN = bearer("root", ["admin"]);
export const OPERATOR = bearer("olga", ["operator"]);
export const VIEWER = bearer("vera", ["viewer"]);

/** The credentials of `subject`, who may belong to `tenant` and be held to `scope`. */
export function bearer(subject: string, roles: string[], tenant?: string, scope?: string): Record<string, string> {
  const claims = {
    tenant_id: tenant,
    scope,
    sub: subject,
    roles,
    iss: "provide-uterm",
    aud: "provide-uterm-server",
    iat: NOW,
    exp: NOW + 600,
  };
  return { Authorization: `Bearer ${encodeJwt(claims, JWT_SECRET)}` };
}

/** A server with `sessions`, which start only when they are told to. */
export function serve(
  sessions: readonly Document[] = [{ session_id: "s1" }],
  document: Document = {},
  options: BootstrapOptions = {},
): BootstrappedServer {
  return bootstrapServer({
    document: {
      auth: JWT_AUTH,
      sessions: sessions.map((session) => ({ auto_start: false, ...session })),
      ...document,
    },
    now: () => NOW,
    ...options,
  });
}

/** What `make` makes with a clock that was a minute behind `now` while it did: a gateway's first seconds are over. */
export function madeEarlier<T>(make: (now: () => number) => T, now: () => number = () => NOW): T {
  let ago = 60;
  const made = make(() => now() - ago);
  ago = 0;
  return made;
}

/** What a server answers. */
export interface Answer {
  status: number;
  // biome-ignore lint/suspicious/noExplicitAny: whatever the route says
  body: any;
}

/** Ask `server` for a WebSocket: the peer's end of it, or the status it is refused with. */
export async function converse(
  { app }: Pick<BootstrappedServer, "app">,
  path: string,
  headers: Record<string, string> = ADMIN,
): Promise<FakeSocket | number> {
  const opened = await app.upgrade(new Request(`http://127.0.0.1${path}`, { headers }));
  return opened instanceof Response ? opened.status : new FakeSocket().serve(opened);
}

/** Ask `server` for something, as an admin unless `headers` say otherwise. Text is sent as it is. */
export async function ask(
  { app }: Pick<BootstrappedServer, "app">,
  method: string,
  path: string,
  body?: unknown,
  headers: Record<string, string> = ADMIN,
): Promise<Answer> {
  const sent = body === undefined ? {} : { body: typeof body === "string" ? body : JSON.stringify(body) };
  const typed = body === undefined ? headers : { "Content-Type": "application/json", ...headers };
  const response = await app.handle(new Request(`http://127.0.0.1${path}`, { method, headers: typed, ...sent }));
  return { status: response.status, body: response.status === 204 ? null : await response.json() };
}

/** What a door says to `good` when it is not called JSON, called nothing, or is no UTF-8. */
export async function badlySent(
  server: Pick<BootstrappedServer, "app">,
  method: string,
  path: string,
  good: Record<string, unknown>,
  headers: Record<string, string>,
): Promise<[number, unknown][]> {
  const said: [number, unknown][] = [];
  const text = JSON.stringify(good);
  for (const [type, body] of [
    [undefined, text],
    ["text/plain", text],
    ["application/x-www-form-urlencoded", text],
    ["application/json", `${text.slice(0, -1)}\xff}`],
  ]) {
    const request = new Request(`http://127.0.0.1${path}`, {
      method,
      headers: { ...headers, ...(type !== undefined && { "content-type": type }) },
      // As bytes, or the platform names a type itself.
      body: Buffer.from(body as string, "latin1"),
    });
    const answer = await server.app.handle(request);
    said.push([answer.status, (await answer.json()).detail]);
  }
  return said;
}

/** What {@link badlySent} finds at every door. */
export const REFUSED_BODIES = [
  ...Array(3).fill([422, "request body must be a JSON object"]),
  [400, "There was an error parsing the body"],
];
