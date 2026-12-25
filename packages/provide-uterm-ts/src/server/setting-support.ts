//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Holding a configuration to what this server does with each setting.
 *
 * {@link SETTING_SUPPORT} says what that is; this reads a document by it. A
 * setting at its default asks for nothing, so a document that spells the
 * defaults out starts as an empty one does.
 *
 * Neither the refusal nor the warning holds a value: half of these settings
 * are credentials, and all of them end up in a log.
 */

import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { SETTING_SUPPORT, type SettingSupport } from "./setting-support-table.ts";

type Settings = Readonly<Record<string, unknown>>;

/** A setting that differs from its default. */
interface ChangedSetting {
  name: string;
  value: unknown;
  /** The session it was set on, for a setting of one. */
  sessionId?: string;
}

/** Whether a top-level value is a table of settings. None of them can be null. */
const isSection = (value: unknown): value is Settings => typeof value === "object" && !Array.isArray(value);

/** Whether a setting is at its default. An empty text where there is none by default is none too. */
const isDefault = (value: unknown, fallback: unknown): boolean =>
  JSON.stringify(value) === JSON.stringify(fallback) || (value === "" && fallback === null);

/** The settings of one table that differ from `defaults`, named under `prefix`. */
function changedIn(table: Settings, defaults: Settings, prefix = ""): ChangedSetting[] {
  return Object.entries(table)
    .filter(([key, value]) => !isDefault(value, defaults[key]))
    .map(([key, value]) => ({ name: `${prefix}${key}`, value }));
}

/** Every setting of `config` that differs from its default. */
function changedSettings(config: Settings): ChangedSetting[] {
  // What a session is unless it says otherwise, as the defaults' own session has it.
  const [plainSession] = SERVER_CONFIG_DEFAULTS.sessions as readonly [Settings];
  return Object.entries(config).flatMap(([key, value]) => {
    if (key === "sessions") {
      return (value as Settings[]).flatMap((session) =>
        changedIn(session, plainSession, "sessions.").map((setting) => ({
          ...setting,
          sessionId: session.session_id as string,
        })),
      );
    }
    return isSection(value)
      ? changedIn(value, SERVER_CONFIG_DEFAULTS[key] as Settings, `${key}.`)
      : changedIn({ [key]: value }, SERVER_CONFIG_DEFAULTS);
  });
}

/**
 * Hold `config` to what this server does with each setting.
 *
 * @param config The whole configuration, merged over the defaults and coerced.
 * @returns What is wrong with it, a line for each setting that is refused.
 *   Otherwise nothing, and `logger` is told of each setting without effect.
 */
export function refuseUnservedSettings(config: Settings, logger: Logger): string | undefined {
  const refusals: string[] = [];
  const warnings: Record<string, string>[] = [];
  for (const { name, value, sessionId } of changedSettings(config)) {
    const { handling, reason, values } = SETTING_SUPPORT[name] as SettingSupport;
    if (handling === "refused") {
      refusals.push(`${name}: the TypeScript server does not implement this setting: ${reason}`);
    } else if (values !== undefined && !values.includes(value as string)) {
      refusals.push(`${name}: the TypeScript server does not implement this value: it serves ${values.join(", ")}`);
    } else if (handling === "warned") {
      warnings.push({ name, reason, ...(sessionId === undefined ? {} : { session_id: sessionId }) });
    }
  }
  if (refusals.length > 0) {
    return refusals.join("\n");
  }
  for (const warning of warnings) {
    logger.warn(warning, "setting_without_effect");
  }
  return undefined;
}
