//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * One request to a URL the operator configured, and its small answer.
 *
 * Port of `send_checked` of the Python module `provide.uterm.server._http`. It
 * goes to the addresses the egress guard checked, or through the operator's
 * proxy, and a redirect is an answer.
 */

import { dialTcp } from "./dial.ts";
import { causeWithoutUrl } from "./display-url.ts";
import { assertWebhookTargetAllowed, type Resolver } from "./egress.ts";
import type { OutboundAnswer, OutboundRequest } from "./send.ts";

/** The longest timer of the platform, in seconds, and a little less. */
const MAX_TIMEOUT_S = 2 ** 31 / 1000 - 1;

/** What to send, and through what. */
export interface CheckedRequest extends Omit<OutboundRequest, "route" | "timeoutS"> {
  /** For all of it, from the name lookup to the last byte. */
  timeoutS: number;
  /** `security.egress_proxy_url`. */
  egressProxyUrl?: string | undefined;
  resolve?: Resolver | undefined;
}

/** How whoever sends reaches what the operator configured. The platform's own way unless a test says otherwise. */
export type OutboundWay = Pick<CheckedRequest, "egressProxyUrl" | "resolve" | "dial" | "ca" | "signal">;

/**
 * Send it, and read the answer.
 *
 * @throws When the target is not allowed, nothing accepts, the answer is too long
 *   or compressed, which nobody asked for, `timeoutS` is over, or `signal` ends it.
 */
export async function sendChecked(request: CheckedRequest): Promise<OutboundAnswer> {
  const { egressProxyUrl, resolve, dial = dialTcp, headers, signal, ...rest } = request;
  // With more than the platform's longest timer, there would be no time at all.
  const timeoutS = Math.min(request.timeoutS, MAX_TIMEOUT_S);
  const until = performance.now() + timeoutS * 1000;
  const over = new AbortController();
  const send = async (): Promise<OutboundAnswer> => {
    const route = await assertWebhookTargetAllowed(request.url, { egressProxyUrl, resolve });
    const { sendAlongRoute } = await import("./send.ts");
    const answer = await sendAlongRoute({
      ...rest,
      route,
      headers: { ...headers, "Accept-Encoding": "identity" },
      timeoutS,
      // Every address in turn, and all of them in the time there is.
      dial: (address, port) => {
        over.signal.throwIfAborted();
        return dial(address, port, Math.max(until - performance.now(), 1) / 1000);
      },
      signal: over.signal,
    });
    if (request.statusOnly !== true && (answer.headers["content-encoding"] ?? "identity") !== "identity") {
      throw new Error("the answer is compressed, which was not asked for");
    }
    return answer;
  };
  const ended = new Promise<never>((_resolve, reject) => {
    over.signal.addEventListener("abort", () => reject(over.signal.reason));
  });
  const hangUp = () => over.abort(new Error("given up"));
  const timer = setTimeout(() => over.abort(new Error("timed out")), timeoutS * 1000);
  signal?.addEventListener("abort", hangUp);
  try {
    signal?.throwIfAborted();
    return await Promise.race([send(), ended]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", hangUp);
  }
}

/** What to say of an `error` about `url`: never the credentials the URL may hold. */
export function failureText(error: unknown, url: string): string {
  const said = causeWithoutUrl(error, url);
  return said instanceof Error ? said.message : "what went wrong quotes the URL";
}
