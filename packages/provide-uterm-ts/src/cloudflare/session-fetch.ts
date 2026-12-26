//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which session a request is for, and who may redeem a tunnel invite.
 *
 * Port of the admission half of
 * `provide.uterm.cloudflare.do.session_runtime.fetch`.
 *
 * The Durable Object's own identity comes back as `default` on the Cloudflare
 * Python runtime, so the session's id is recovered from the URL path instead,
 * which is read as the Worker read it: decoded once, and then taken apart. So
 * an encoded slash separates here what it separated there.
 *
 * The invite-redemption route is emitted only by the Worker when it proxies
 * `/s/{id}`, and is deliberately absent from the public route table. Three
 * things must hold or the answer is 404: the internal provenance header
 * matches, the session id is well-formed, and it is *this* session. Any one of
 * them missing means somebody found the route rather than being sent to it.
 */

import { pathOf } from "./session-id.ts";

/** The route the Worker proxies an invite redemption to. */
export const INVITE_REDEEM_PREFIX = "/_internal/tunnel-invite/";

/** The header that says the Worker sent this, rather than a browser. */
export const INVITE_REDEEM_HEADER = "X-Provide-Uterm-Internal";

/** What that header has to say. */
export const INVITE_REDEEM_PROVENANCE = "worker-invite-redemption-v1";

/** What the Worker asks of a session's object, and nobody else. */
export type InternalAction = "redeem" | "credentials" | "login" | "end";

const ACTIONS: ReadonlySet<unknown> = new Set(["redeem", "credentials", "login", "end"] satisfies InternalAction[]);

const isAction = (name: unknown): name is InternalAction => ACTIONS.has(name);

/** The identity a Durable Object reports when it does not know its own. */
export const UNKNOWN_WORKER_ID = "default";

/**
 * The route prefixes a session id follows.
 *
 * Ordered as the reference orders them; the first match wins, and none of them
 * is a prefix of another so the order does not change any answer.
 */
export const WORKER_ID_PREFIXES: readonly string[] = [
  "/ws/worker/",
  "/ws/browser/",
  "/ws/raw/",
  "/tunnel/",
  "/worker/",
  "/api/sessions/",
];

/**
 * The session id a URL names, or nothing when it names none.
 *
 * Called only when the runtime does not already know its own id — a runtime
 * that does keeps it, because the URL is the caller's and the identity is not.
 *
 * @param currentWorkerId What the runtime already believes.
 * @param url The request's URL, which may be unreadable.
 */
export function lazyWorkerId(currentWorkerId: string, url: string | undefined): string {
  if (currentWorkerId !== UNKNOWN_WORKER_ID) {
    return currentWorkerId;
  }
  let path: string;
  try {
    path = pathOf({ url: url as string });
  } catch {
    // An unreadable URL leaves the identity alone rather than clearing it:
    // there is nothing better to put there.
    return currentWorkerId;
  }
  if (path.startsWith(INVITE_REDEEM_PREFIX)) {
    // Not an ordinary path, whatever it says.
    return internalRequest(path)?.sessionId || currentWorkerId;
  }
  const prefix = WORKER_ID_PREFIXES.find((start) => path.startsWith(start));
  return (prefix && path.slice(prefix.length).split("/")[0]) || currentWorkerId;
}

/**
 * Whether an invite redemption may proceed.
 *
 * All three conditions, and the reason each is here: the provenance header
 * says the Worker sent this rather than a browser finding the route; a
 * well-formed id says the path was not crafted; and matching *this* session
 * says the request reached the object it names rather than any other.
 */
export function inviteRedemptionAllowed(provenance: string | undefined, sessionId: string, workerId: string): boolean {
  return (
    provenance === INVITE_REDEEM_PROVENANCE && sessionId !== "" && !sessionId.includes("/") && sessionId === workerId
  );
}

/** What the path of a request from the Worker asks, and of which session, if it is one. */
export function internalRequest(path: string): { sessionId: string; action: InternalAction } | undefined {
  // `["", "_internal", "tunnel-invite", "<id>", "<action>"]` and nothing else.
  const [, , , segment, action, ...more] = path.split("/");
  if (!path.startsWith(INVITE_REDEEM_PREFIX) || !isAction(action) || more.length > 0) {
    return undefined;
  }
  return { sessionId: segment as string, action };
}
