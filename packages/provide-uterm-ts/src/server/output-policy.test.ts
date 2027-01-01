//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, test, vi } from "vitest";
import { StreamRedactor } from "../redaction/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { configuredOutputPolicy, outputRules } from "./output-policy.ts";
import { PolicyWebhook } from "./policy-webhook.ts";

test("shared output policy corpus", () => {
  const corpus = loadGolden<{
    sample: string;
    default: string;
    answers: { answer: { rules?: unknown }; text?: string }[];
  }>("output_policy.json");
  for (const { answer, text } of corpus.answers) {
    const rules = outputRules(answer.rules);
    expect(new StreamRedactor(rules).redact(corpus.sample)).toBe(text ?? corpus.default);
  }
});

test("output decisions coalesce, isolate roles, expire and cap completed answers", async () => {
  vi.useFakeTimers({ toFake: ["performance"] });
  const ask = vi
    .spyOn(PolicyWebhook.prototype, "ask")
    .mockRejectedValueOnce(new Error("unavailable"))
    .mockResolvedValue({ rules: [] });
  try {
    const decision = configuredOutputPolicy({
      governance: { output_policy: "webhook", output_policy_webhook_url: "https://policy.example/output" },
      security: {},
    });
    if (!decision) throw new Error("missing gate");
    const reader = { workerId: "one", role: "viewer" } as const;
    const [first, second] = await Promise.all([decision(reader), decision(reader)]);
    expect(first.length).toBeGreaterThan(0);
    expect(second).toEqual(first);
    expect(second).not.toBe(first);
    await decision(reader);
    expect(ask).toHaveBeenCalledTimes(1);
    expect(await decision({ ...reader, role: "admin" })).toEqual([]);
    expect(ask).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(1000);
    expect(await decision(reader)).toEqual([]);
    expect(ask).toHaveBeenCalledTimes(3);
    for (let n = 0; n < 256; n++) await decision({ ...reader, workerId: String(n) });
    await decision(reader);
    expect(ask).toHaveBeenCalledTimes(260);
  } finally {
    ask.mockRestore();
    vi.useRealTimers();
  }
});

test("retains all in-flight output decisions and falls back locally at capacity", async () => {
  const ask = vi.spyOn(PolicyWebhook.prototype, "ask").mockResolvedValue({ rules: [] });
  try {
    const decide = configuredOutputPolicy({
      governance: { output_policy: "webhook", output_policy_webhook_url: "https://policy.example/output" },
      security: {},
    });
    if (!decide) throw new Error("missing gate");
    const pending = Array.from({ length: 256 }, (_, i) => decide({ workerId: String(i), role: "viewer" }));
    expect((await decide({ workerId: "overflow", role: "viewer" })).length).toBeGreaterThan(0);
    expect(ask).toHaveBeenCalledTimes(256);
    await Promise.all(pending);
  } finally {
    ask.mockRestore();
  }
});
