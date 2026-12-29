//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { extractW3cContext, runWithContext, shouldAllow } from "@provide-io/telemetry";

// The SDK accepts additional versions, uppercase IDs and unrestricted flags.
// Our HTTP contract accepts a single version 00 value with two lowercase flag digits.
const PARENT = /^00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$/;

export function traceFields(headers: readonly string[]): Record<string, string> {
  const [value = ""] = headers;
  if (headers.length !== 1 || !PARENT.test(value)) return {};
  const { traceId, spanId } = extractW3cContext({ traceparent: value });
  if (!traceId || !spanId) return {};
  return { trace_id: traceId, parent_span_id: spanId, trace_flags: value.slice(-2) };
}

/** Node's AsyncLocalStorage scopes the SDK fields, including across awaits and failures. */
export function requestScope<T>(headers: Headers, route: string, run: () => T): T {
  if (!shouldAllow("context")) return run();
  // Headers joins duplicates with commas. A joined value cannot match PARENT.
  const parent = headers.get("traceparent");
  return runWithContext({ route, ...traceFields(parent === null ? [] : [parent]) }, run);
}
