//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What `wrangler.toml` names as the Worker: the handler of requests, and the
 * class of the Durable Objects.
 *
 * On its own, because workerd takes every export of this module for something
 * it is to serve.
 */

import { setupTelemetry } from "@provide-io/telemetry";
import { handleRequest } from "./worker.ts";

export { SessionRuntime } from "./session-runtime.ts";

setupTelemetry({
  serviceName: "provide-uterm-cloudflare",
  logFormat: "json",
  logLevel: "warn",
  captureToWindow: false,
});

export default { fetch: handleRequest };
