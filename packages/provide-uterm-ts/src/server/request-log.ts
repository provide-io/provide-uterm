//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Count requests and log only the method category and matched route. */

import type { Logger } from "../telemetry/index.ts";
import type { SessionHub } from "./session-hub.ts";

const METHODS = new Set(["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"]);

/** Short printable request IDs can be echoed in the response header. */
const REQUEST_ID = /^[!-~]{1,128}$/;

/**
 * Retain the caller's request ID only on the response.
 *
 * @throws What `answer` throws.
 */
export async function loggedRequest(
  request: Request,
  answer: () => Promise<Response>,
  { store }: Pick<SessionHub, "store">,
  logger: Logger,
  path = "unmatched",
): Promise<Response> {
  const sent = request.headers.get("x-request-id");
  const requestId = sent !== null && REQUEST_ID.test(sent) ? sent : crypto.randomUUID();
  const line = { method: METHODS.has(request.method) ? request.method : "OTHER", path };
  const started = performance.now();
  store.metric("http_requests_total");
  let response: Response;
  try {
    response = await answer();
  } catch (error) {
    store.metric("http_requests_error_total");
    logger.error(line, "http_request_failed");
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
