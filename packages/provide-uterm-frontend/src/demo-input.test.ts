//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { render } from "lit";
import { describe, expect, it, vi } from "vitest";
import { demoInput, editDemo, isDemo } from "./demo-input.js";

describe("demo editor", () => {
  it("leaves unrelated prompts and ordinary shell output alone", () => {
    expect(isDemo(null, "Built-in commands only.")).toBe(false);
    expect(isDemo({prompt_id:"shell_prompt"}, "other")).toBe(false);
    expect(isDemo({prompt_id:"shell_prompt"}, "Demo: Built-in commands only.")).toBe(true);
  });

  it("submits once, handling backspace, pasted newlines and cancellation locally", ({ onTestFinished }) => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    onTestFinished(() => host.remove());
    const send = vi.fn();
    editDemo(host, "discard");
    render(demoInput(send), host);
    for (const key of ["\t", "/nick ", "Jules", "😄", "\x7f", "\x1b[A"]) editDemo(host, key);
    expect(send).not.toHaveBeenCalled();
    editDemo(host, "\r");
    expect(send).toHaveBeenCalledWith("/nick Jules");
    editDemo(host, "/say one\ntwo");
    expect(host.querySelector("input")?.value).toBe("/say one two");
    editDemo(host, "\x03");
    editDemo(host, "\r");
    expect(send).toHaveBeenCalledTimes(1);
  });
});
