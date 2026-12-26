//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Counts and logs each request, and names it. */

import { legibleFingerprints } from "../sshlogin/index.ts";
import type { Logger } from "../telemetry/index.ts";
import type { SessionHub } from "./session-hub.ts";

/** What a name that a caller gives its request may be: short, and nothing that could forge a line of the log. */
const REQUEST_ID = /^[!-~]{1,128}$/;

/**
 * Answer `request` with what `answer` makes of it, under the name it goes by in the log.
 *
 * @throws What `answer` throws.
 */
export async function loggedRequest(
  request: Request,
  answer: () => Promise<Response>,
  { store }: Pick<SessionHub, "store">,
  logger: Logger,
): Promise<Response> {
  const sent = request.headers.get("x-request-id");
  const requestId = sent !== null && REQUEST_ID.test(sent) ? sent : crypto.randomUUID();
  // The path is as sent, percent-encoded.
  const path = legibleFingerprints(new URL(request.url).pathname);
  const line = { request_id: requestId, method: request.method, path };
  const started = performance.now();
  store.metric("http_requests_total");
  let response: Response;
  try {
    response = await answer();
  } catch (error) {
    store.metric("http_requests_error_total");
    logger.error({ ...line, error }, "http_request_failed");
    throw error;
  }
  const { status } = response;
  if (status >= 500) {
    store.metric("http_requests_5xx_total");
  } else if (status >= 400) {
    store.metric("http_requests_4xx_total");
  }
  response.headers.set("x-request-id", requestId);
  logger.info({ ...line, status, duration_ms: Math.round((performance.now() - started) * 100) / 100 }, "http_request");
  return response;
}
