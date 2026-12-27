//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { configFromEnv, LogSeverity, parseLevel, pinoLevelName, setupTelemetryAsync } from "@provide-io/telemetry";

// The SDK writes levels below WARN to stdout. Both commands reserve it for program output.
const config = configFromEnv();
await setupTelemetryAsync({
  serviceName: "provide-uterm",
  logLevel: pinoLevelName(Math.max(LogSeverity.Warn, parseLevel(config.logLevel))),
  logModuleLevels: {},
  logFormat: "json",
  logSanitize: true,
  sanitizeFields: [...config.sanitizeFields, "keys", "queued_keys", "access_token", "resume_token", "screen"],
  captureToWindow: false,
});
