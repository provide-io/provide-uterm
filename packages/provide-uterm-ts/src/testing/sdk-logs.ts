//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getConfig, setupTelemetry } from "@provide-io/telemetry";
import { onTestFinished, vi } from "vitest";

/** Observe the SDK's public JSON console output without intercepting production logs. */
export function sdkLogs(): Record<string, unknown>[] {
  const prior = getConfig();
  setupTelemetry({ logFormat: "json", captureToWindow: false, logLevel: "trace" });
  const records: Record<string, unknown>[] = [];
  for (const method of ["debug", "log", "warn", "error"] as const) {
    const spy = vi.spyOn(console, method).mockImplementation((value: string) => {
      records.push(JSON.parse(value));
    });
    onTestFinished(() => spy.mockRestore());
  }
  onTestFinished(() => setupTelemetry(prior));
  return records;
}
