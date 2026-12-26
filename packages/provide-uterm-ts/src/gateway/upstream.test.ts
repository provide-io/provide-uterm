//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ControlFrameDecoder, encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import {
  applyRedirect,
  openingFrames,
  type TextEncoding,
  telnetLineEnds,
  UpstreamDecoder,
  withColormode,
} from "./index.ts";

/** What a gateway makes of `frame`. */
function told(frame: Record<string, unknown>) {
  return new UpstreamDecoder("latin-1").read(encodeControlFrame(frame));
}

/** The bytes a client is shown of `text`. */
function shown(text: string, encoding: TextEncoding): string {
  const events = new UpstreamDecoder(encoding).read(encodeTerminalData(text));
  return events.map((event) => (event.type === "data" ? Buffer.from(event.bytes).toString("latin1") : "")).join("");
}

describe("what an upstream says", () => {
  it("is shown as the terminal of the client reads it", () => {
    expect(shown("\u00ff\u2500\u{1f600}!", "latin-1")).toBe("\u00ff??!");
    expect(shown("\u2500\u{1f600}!", "cp437")).toBe("\u00c4?!");
    expect(shown("\u2500", "utf-8")).toBe("\u00e2\u0094\u0080");
  });

  it("is shown as it is when it is bytes", () => {
    const bytes = Uint8Array.of(0x10, 0x02, 0xff);
    expect(new UpstreamDecoder("cp437").read(bytes)).toEqual([{ type: "data", bytes }]);
  });

  it("may be about the session and not for the client", () => {
    expect(told({ type: "session_token", token: "t", player_id: 7 })).toEqual([
      { type: "token", token: { token: "t", playerId: 7 } },
    ]);
    expect(told({ type: "session_token", token: 12, player_id: "seven" })).toEqual([
      { type: "token", token: { token: "12", playerId: undefined } },
    ]);
    expect(told({ type: "resume_ok" })).toEqual([{ type: "resumed" }]);
    expect(told({ type: "resume_failed" })).toEqual([{ type: "resume_failed" }]);
    expect(told({ type: "redirect", path: "/two" })).toEqual([{ type: "redirect", path: "/two" }]);
  });

  it.each([
    { type: "session_token" },
    { type: "session_token", token: "" },
    { type: "session_token", token: { secret: true } },
    { type: "session_token", token: "x".repeat(8193) },
    { type: "redirect" },
    { type: "redirect", path: "" },
    { type: "redirect", path: 7 },
    { type: "hello" },
    {},
  ])("means nothing to a gateway: %j", (frame) => {
    expect(told(frame)).toEqual([]);
  });
});

describe("where a redirect leads", () => {
  it("preserves accepted paths and rejects invalid paths across ports", () => {
    const file = new URL("../../../../spec/gateway_redirects.json", import.meta.url);
    const paths: { max_bytes: number; accepted: string[]; rejected: string[] } = JSON.parse(readFileSync(file, "utf8"));
    const origin = "wss://host.example";
    const current = `${origin}/old?q=1`;
    for (const path of [...paths.accepted, `/${"a".repeat(paths.max_bytes - 1)}`]) {
      expect(applyRedirect(current, path)).toBe(origin + path);
    }
    for (const path of [...paths.rejected, `/${"é".repeat(paths.max_bytes / 2)}`]) {
      expect(applyRedirect(current, path)).toBeUndefined();
    }
  });

  it.each([
    ["ws://host:9/one?a=1", "/two", "ws://host:9/two"],
    ["wss://user:pw@host/one", "/two?b=2?3", "wss://user:pw@host/two?b=2?3"], // pragma: allowlist secret
    ["ws://[::1]:9", "/two", "ws://[::1]:9/two"],
    // Still on the host, whatever it looks like.
    ["ws://host/one", "/\\evil", "ws://host/\\evil"],
    ["ws://host/one", "/@evil", "ws://host/@evil"],
  ])("from %s to %s", (current, path, target) => {
    expect(applyRedirect(current, path)).toBe(target);
    expect(new URL(target).host).toBe(new URL(current).host);
  });

  it.each(["two", "", "//evil/two", "ws://evil/two", "/two?next=ws://evil", "/two#three", `/${"x".repeat(8192)}`])(
    "is nowhere for %j",
    (path) => {
      expect(applyRedirect("ws://host/one", path)).toBeUndefined();
    },
  );
});

describe("what a gateway says", () => {
  /** The frames in `texts`. */
  const frames = (texts: string[]) =>
    texts
      .flatMap((text) => new ControlFrameDecoder().feed(text))
      .map((chunk) => chunk.kind === "control" && chunk.control);

  it("begins with its session and what is spoken", () => {
    const hello = { type: "hello", v: 1, features: ["supports_redirect"] };
    expect(frames(openingFrames(undefined))).toEqual([hello]);
    expect(frames(openingFrames({ token: "t", playerId: 7 }))).toEqual([
      { type: "resume", token: "t", player_id: 7 },
      hello,
    ]);
  });

  it("names the colours of the client in the URL", () => {
    expect(withColormode("ws://host/one", undefined)).toBe("ws://host/one");
    expect(withColormode("ws://host/one", "256")).toBe("ws://host/one?colormode=256");
    expect(withColormode("ws://host/one?a=1", "16")).toBe("ws://host/one?a=1&colormode=16");
  });

  it("ends lines for telnet once", () => {
    const text = (raw: Uint8Array) => Buffer.from(raw).toString("latin1");
    expect(text(telnetLineEnds(Buffer.from("a\nb\r\nc\r\n\nd\r", "latin1")))).toBe("a\r\nb\r\nc\r\n\r\nd\r");
  });
});
