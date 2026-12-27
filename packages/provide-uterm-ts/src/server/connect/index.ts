//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The connectors this server runs sessions with. */

import {
  pyTruthy,
  registerConnector,
  type SessionConnectorFactory,
  SshSessionConnector,
  TelnetSessionConnector,
  WebSocketSessionConnector,
} from "../../connectors/index.ts";
import { type Send, UshellConnector } from "../../shell/index.ts";
import { diagnosticCode } from "../../telemetry/error-code.ts";
import type { Logger } from "../../telemetry/index.ts";
import { loadCodec } from "../picture-codecs.ts";
import { CaptureConnector } from "./capture.ts";
import type { TargetPolicy } from "./dial-target.ts";
import { HostedPty } from "./pty.ts";
import { connectSsh } from "./ssh.ts";
import { telnetTransport } from "./telnet.ts";
import { connectWebSocket } from "./websocket.ts";

/** Where a session with these settings may not go. */
function policyOf(config: Readonly<Record<string, unknown>>): TargetPolicy {
  return { blockPrivate: pyTruthy(config.block_private_connector_targets) };
}

/** Each kind of connector a session can name, besides the reference one, which needs nothing of this machine. */
export function hostedConnectors(logger: Logger): ReadonlyMap<string, SessionConnectorFactory> {
  return new Map<string, SessionConnectorFactory>([
    [
      "telnet",
      (id, name, config) =>
        new TelnetSessionConnector(id, name, config, { transport: telnetTransport(policyOf(config)) }),
    ],
    [
      "ssh",
      (id, name, config) =>
        new SshSessionConnector(id, name, config, {
          connect: (options) => connectSsh(options, policyOf(config)),
          onInsecureHostCheck: () =>
            logger.warn(
              { guidance: "Host key verification is disabled. Configure known_hosts to enable it." },
              "ssh_connector_no_known_hosts",
            ),
          onLost: (_sessionId, error) => logger.warn({ error: diagnosticCode(error) }, "ssh_connector_receive_failed"),
        }),
    ],
    [
      "websocket",
      (id, name, config) =>
        new WebSocketSessionConnector(id, name, config, { connect: (url) => connectWebSocket(url, policyOf(config)) }),
    ],
    ["pty_capture", (id, _name, config) => new CaptureConnector(id, config, logger)],
    ["pty", (id, name, config) => new HostedPty(id, name, config)],
    // What the server hands in, and nothing that a session says of itself.
    [
      "ushell",
      (id, _name, { send, input_mode }) =>
        new UshellConnector(id, {
          inputMode: String(input_mode ?? "open"),
          send: send as Send | undefined,
          codec: loadCodec,
        }),
    ],
  ]);
}

/** Make them known by name. */
export function registerHostedConnectors(logger: Logger): void {
  for (const [name, factory] of hostedConnectors(logger)) {
    registerConnector(name, factory);
  }
}
