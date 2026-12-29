//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where a hosted session is allowed to connect out to.
 *
 * Port of the Python module `provide.uterm.server.egress`.
 *
 * `send.ts` is absent because it imports `node:http`, which this barrel must
 * not pull into the package's default entry. What sends imports it by path,
 * when it first has something to send.
 */

export * from "./dial.ts";
export * from "./display-url.ts";
export * from "./egress.ts";
export * from "./proxy-url.ts";
export * from "./send-checked.ts";
export * from "./webhook-url.ts";
