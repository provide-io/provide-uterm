//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Whether a session may reach what its connector is pointed at.
 *
 * Port of `assert_session_egress_allowed`. Asked before a session is created
 * or its settings change, so that whoever asked hears of it. The connector
 * judges the address again when it dials, and that one counts.
 */

import { parseWsUrl } from "../connectors/index.ts";
import { assertConnectorTargetAllowed, EgressBlockedError, type Resolver } from "../egress/index.ts";
import { bracketsAreValid, netlocOf } from "../pycompat/index.ts";

/** How strictly targets are judged. */
export interface SessionEgressPolicy {
  /** `security.block_private_connector_targets`. */
  blockPrivate: boolean;
  resolve?: Resolver;
}

/** The host a WebSocket connector is pointed at. */
function websocketHost(url: unknown): string {
  if (url === undefined || url === null) {
    throw new EgressBlockedError("websocket connector requires connector_config.url");
  }
  const text = String(url);
  if (!bracketsAreValid(netlocOf(text))) {
    throw new EgressBlockedError("websocket connector_config.url is not a valid URL");
  }
  const { scheme, host } = parseWsUrl(text);
  if (scheme !== "ws" && scheme !== "wss") {
    throw new EgressBlockedError("websocket connector_config.url scheme must be ws or wss");
  }
  if (host === "") {
    throw new EgressBlockedError("websocket connector_config.url must include a host");
  }
  // Check the same URL and hostname the live connector will dial.
  if (!URL.canParse(text)) {
    throw new EgressBlockedError("websocket connector_config.url is not a valid URL");
  }
  return new URL(text).hostname.replace(/^\[|\]$/g, "");
}

/** The host a connector is pointed at, or nothing for one that dials nobody. */
function targetHost(connectorType: string, config: Readonly<Record<string, unknown>>): string | undefined {
  if (connectorType === "websocket") {
    return websocketHost(config.url);
  }
  if (connectorType !== "ssh" && connectorType !== "telnet") {
    return undefined;
  }
  if (connectorType === "ssh" && (config.client_key_path ?? null) !== null) {
    throw new EgressBlockedError("ssh connector_config.client_key_path is not supported");
  }
  return (config.host ?? null) === null ? undefined : String(config.host);
}

/**
 * @throws {EgressBlockedError} When the session may not go there, or it does
 *   not say where.
 */
export async function assertSessionEgressAllowed(
  connectorType: string,
  config: Readonly<Record<string, unknown>>,
  policy: SessionEgressPolicy,
): Promise<void> {
  const host = targetHost(connectorType, config);
  if (host !== undefined) {
    await assertConnectorTargetAllowed(host, policy);
  }
}
