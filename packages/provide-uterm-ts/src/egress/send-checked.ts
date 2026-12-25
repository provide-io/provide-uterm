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

/** What to send, and through what. */
export interface CheckedRequest extends Omit<OutboundRequest, "route" | "timeoutS" | "signal"> {
  /** For all of it, from the name lookup to the last byte. */
  timeoutS: number;
  /** `security.egress_proxy_url`. */
  egressProxyUrl?: string | undefined;
  resolve?: Resolver | undefined;
}

/** How whoever sends reaches what the operator configured. The platform's own way unless a test says otherwise. */
export type OutboundWay = Pick<CheckedRequest, "egressProxyUrl" | "resolve" | "dial" | "ca">;

/**
 * Send it, and read the answer.
 *
 * @throws When the target is not allowed, nothing accepts, the answer is too long
 *   or compressed, which nobody asked for, or `timeoutS` is over.
 */
export async function sendChecked(request: CheckedRequest): Promise<OutboundAnswer> {
  const { egressProxyUrl, resolve, timeoutS, dial = dialTcp, headers, ...rest } = request;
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
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(new Error("timed out"));
      over.abort();
    }, timeoutS * 1000);
  });
  try {
    return await Promise.race([send(), deadline]);
  } finally {
    clearTimeout(timer);
  }
}

/** What to say of an `error` about `url`: never the credentials the URL may hold. */
export function failureText(error: unknown, url: string): string {
  const said = causeWithoutUrl(error, url);
  return said instanceof Error ? said.message : "what went wrong quotes the URL";
}
