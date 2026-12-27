//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

const NETWORK_ERRORS = new Set([
  "EISDIR",
  "EADDRINUSE",
  "ECONNRESET",
  "ECONNREFUSED",
  "ECONNABORTED",
  "ENETUNREACH",
  "EHOSTUNREACH",
  "ETIMEDOUT",
  "ENOTFOUND",
  "EPIPE",
]);

/** Remote peers can influence messages, stack traces, names and even error codes. */
export function diagnosticCode(error: unknown): string {
  if (error instanceof Error) {
    const code: unknown = Object.getOwnPropertyDescriptor(error, "code")?.value;
    if (typeof code === "string" && NETWORK_ERRORS.has(code)) return code;
    if (error instanceof SyntaxError) return "SyntaxError";
    if (error instanceof TypeError) return "TypeError";
    if (error instanceof RangeError) return "RangeError";
  }
  return "Error";
}
