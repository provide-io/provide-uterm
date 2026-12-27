//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { spawnSync } from "node:child_process";
import {
  getConfig,
  getLogger as provided,
  runWithContext,
  setConsentLevel,
  setSamplingPolicy,
  setTraceContext,
  setupTelemetry,
  setupTelemetryAsync,
} from "@provide-io/telemetry";
import { afterEach, expect, it, vi } from "vitest";
import { getLogger } from "./index.ts";

afterEach(() => {
  vi.restoreAllMocks();
  setTraceContext(undefined, undefined);
  setupTelemetry();
});

it("uses the host's logger and its consent and sampling decisions", () => {
  setupTelemetry({ serviceName: "embedded", captureToWindow: false, logFormat: "json" });
  const seen = vi.spyOn(console, "warn").mockImplementation(() => {});
  const log = getLogger("uterm.test").child({ scope: "outer" });
  setConsentLevel("NONE");
  log.warn({ event: "refused" });
  setConsentLevel("FULL");
  setSamplingPolicy("logs", { defaultRate: 0 });
  log.warn({ event: "sampled_out" });
  setSamplingPolicy("logs", { defaultRate: 1 });
  log.child({ worker_id: "w1" }).warn({ scope: "inner", nested: { password: "private-data" } }, "allowed");
  expect(seen).toHaveBeenCalledTimes(1);
  expect(JSON.parse(seen.mock.calls[0]?.[0])).toMatchObject({
    service: "embedded",
    name: "uterm.test",
    level: "WARN",
    message: "allowed",
    scope: "inner",
    worker_id: "w1",
    nested: { password: "***" },
  });
  expect(getLogger).toBe(provided);
});

it("keeps application configuration and correlates log records across an awaited operation", async () => {
  await setupTelemetryAsync({ serviceName: "embedded", captureToWindow: false, logFormat: "json" });
  const config = getConfig();
  const trace = "4b".repeat(16);
  const span = "c7".repeat(8);
  setTraceContext(trace, span);
  const seen = vi.spyOn(console, "log").mockImplementation(() => {});
  await runWithContext({ request_id: "request-a" }, async () => {
    await Promise.resolve();
    getLogger("uterm.test").info({ event: "connected" });
  });
  getLogger("uterm.test").info({ event: "done" });
  expect(JSON.parse(seen.mock.calls[0]?.[0])).toMatchObject({
    request_id: "request-a",
    trace_id: trace,
    span_id: span,
  });
  expect(JSON.parse(seen.mock.calls[1]?.[0])).not.toHaveProperty("request_id");
  expect(getConfig()).toBe(config);
});

it("keeps CLI stdout for program output and sanitizes diagnostics on stderr", () => {
  const result = spawnSync(
    process.execPath,
    [
      "--input-type=module",
      "-e",
      `process.argv = ["node", "uterm-ts", "--help"];
       await import("./bin/uterm-ts.mjs");
       const { getLogger } = await import("./src/telemetry/index.ts");
       const log = getLogger("uterm.test");
       log.info({ event: "info_probe" });
       log.warn({ queued_keys: "private-data" }, "warning_probe");`,
    ],
    { encoding: "utf8", env: { PROVIDE_LOG_LEVEL: "trace", PROVIDE_LOG_MODULE_LEVELS: "uterm=debug" } },
  );
  expect(result.status).toBe(0);
  expect(result.stdout).toContain("usage:");
  expect(result.stdout).not.toContain("_probe");
  expect(result.stderr).not.toContain("private-data");
  expect(JSON.parse(result.stderr)).toMatchObject({ level: "WARN", message: "warning_probe", queued_keys: "***" });
});

it("keeps the conformance driver response a single JSON line", () => {
  const result = spawnSync(
    process.execPath,
    [
      "--input-type=module",
      "-e",
      `await import("./bin/uterm-conformance.mjs");
       const { getLogger } = await import("./src/telemetry/index.ts");
       getLogger("uterm.test").debug({ event: "debug_probe" });`,
    ],
    { encoding: "utf8", env: { PROVIDE_LOG_LEVEL: "debug" } },
  );
  expect(result.status).toBe(2);
  expect(result.stdout.trim().split("\n")).toHaveLength(1);
  expect(JSON.parse(result.stdout)).toMatchObject({ role: null, status: "error" });
});
