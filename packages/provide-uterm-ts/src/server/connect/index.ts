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
import type { Logger } from "../../telemetry/index.ts";
import type { TargetPolicy } from "./dial-target.ts";
import { HostedPty } from "./pty.ts";
import { connectSsh } from "./ssh.ts";
import { telnetTransport } from "./telnet.ts";
import { connectWebSocket } from "./websocket.ts";

/** Where a session with these settings may not go. */
function policyOf(config: Readonly<Record<string, unknown>>): TargetPolicy {
  return { blockPrivate: pyTruthy(config.block_private_connector_targets) };
}

/** Each kind of connector a session can name, besides the shell, which needs nothing of this machine. */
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
          onInsecureHostCheck: (sessionId, host) =>
            logger.warn({ session_id: sessionId, host }, "ssh_connector_no_known_hosts"),
          onLost: (sessionId, error) =>
            logger.warn({ session_id: sessionId, error: (error as Error).message }, "ssh_connector_receive_failed"),
        }),
    ],
    [
      "websocket",
      (id, name, config) =>
        new WebSocketSessionConnector(id, name, config, { connect: (url) => connectWebSocket(url, policyOf(config)) }),
    ],
    ["pty", (id, name, config) => new HostedPty(id, name, config)],
  ]);
}

/** Make them known by name. */
export function registerHostedConnectors(logger: Logger): void {
  for (const [name, factory] of hostedConnectors(logger)) {
    registerConnector(name, factory);
  }
}
