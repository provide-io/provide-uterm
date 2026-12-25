//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where a session may be pointed. */

import { describe, expect, it } from "vitest";
import { assertSessionEgressAllowed } from "./session-egress.ts";

const resolve = async (host: string) => (host === "inside.example" ? ["10.0.0.7"] : ["8.8.8.8"]);
const judge = (type: string, config: Record<string, unknown>, blockPrivate = true) =>
  assertSessionEgressAllowed(type, config, { blockPrivate, resolve });

describe("where a session may be pointed", () => {
  it.each([
    ["shell", { host: "10.0.0.7" }],
    ["pty", {}],
    ["ssh", {}],
    ["telnet", { host: null }],
    ["ssh", { host: "outside.example", client_key_path: null }],
    ["telnet", { host: "8.8.8.8" }],
    ["websocket", { url: "wss://user:word@outside.example:9/a?b" }], // pragma: allowlist secret
  ])("takes %s %j", async (type, config) => {
    await expect(judge(type, config)).resolves.toBeUndefined();
  });

  it.each([
    ["ssh", { host: "inside.example" }, "resolves to a blocked internal address"],
    ["telnet", { host: "10.0.0.7" }, "blocked internal address"],
    ["websocket", { url: "ws://[::1]/" }, "blocked internal address"],
    ["ssh", { client_key_path: "/k" }, "ssh connector_config.client_key_path is not supported"],
    ["websocket", {}, "websocket connector requires connector_config.url"],
    ["websocket", { url: null }, "websocket connector requires connector_config.url"],
    ["websocket", { url: "ws://[::1/" }, "websocket connector_config.url is not a valid URL"],
    ["websocket", { url: "http://outside.example" }, "websocket connector_config.url scheme must be ws or wss"],
    ["websocket", { url: 7 }, "websocket connector_config.url scheme must be ws or wss"],
    ["websocket", { url: "ws:///path" }, "websocket connector_config.url must include a host"],
  ])("refuses %s %j", async (type, config, reason) => {
    await expect(judge(type, config)).rejects.toThrow(reason);
  });

  it("goes inside where that is allowed, and to a metadata service nowhere", async () => {
    await expect(judge("ssh", { host: "inside.example" }, false)).resolves.toBeUndefined();
    await expect(judge("ssh", { host: "169.254.169.254" }, false)).rejects.toThrow("metadata");
  });
});
