//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { parseWsUrl } from "../connectors/websocket.ts";
import { assertConnectorTargetAllowed, EgressBlockedError } from "../egress/index.ts";
import { coerceSection, validateSection } from "../serverconfig/index.ts";
import { type SessionDefinition, sessionDefinitionFrom } from "./session-status.ts";

const MUTABLE = [
  "display_name",
  "input_mode",
  "visibility",
  "auto_start",
  "tags",
  "recording_enabled",
  "connector_config",
  "owner",
];

export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Check the effective target even when the patch changes only metadata. */
async function checkTarget(
  { connector_type: type, connector_config: config }: SessionDefinition,
  blockPrivate: boolean,
) {
  let host: string;
  if (type === "ssh" || type === "telnet") {
    if (type === "ssh" && config.client_key_path != null) {
      throw new EgressBlockedError("ssh connector_config.client_key_path is not supported");
    }
    if (config.host == null) return;
    host = String(config.host);
  } else if (type === "websocket") {
    if (config.url == null) throw new EgressBlockedError("websocket connector requires connector_config.url");
    const url = String(config.url);
    const parsed = parseWsUrl(url);
    if (parsed.scheme !== "ws" && parsed.scheme !== "wss") {
      throw new EgressBlockedError("websocket connector_config.url scheme must be ws or wss");
    }
    if (!parsed.host) throw new EgressBlockedError("websocket connector_config.url must include a host");
    if (!URL.canParse(url)) throw new EgressBlockedError("websocket connector_config.url is not a valid URL");
    host = new URL(url).hostname;
  } else {
    return;
  }
  await assertConnectorTargetAllowed(host, { blockPrivate });
}

/** Return the entire validated replacement, the original on a no-op, or the first validation error. */
export async function sessionUpdate(
  current: SessionDefinition,
  body: Record<string, unknown>,
  blockPrivate: boolean,
): Promise<SessionDefinition | string> {
  // Filter before the configuration loader can fold unknown keys into connector_config.
  const keys = MUTABLE.filter((key) => Object.hasOwn(body, key));
  if (!keys.length) return current;
  if ("connector_config" in body && !isObject(body.connector_config)) return "connector_config must be an object";
  const merged = { ...current, ...Object.fromEntries(keys.map((key) => [key, body[key]])) };
  try {
    const error = validateSection("SessionDefinition", merged)[0];
    if (error) return error.msg;
    const next = sessionDefinitionFrom(coerceSection("SessionDefinition", merged), current.created_at);
    await checkTarget(next, blockPrivate);
    return next;
  } catch (error) {
    if (error instanceof EgressBlockedError || error instanceof TypeError) return error.message;
    throw error;
  }
}
