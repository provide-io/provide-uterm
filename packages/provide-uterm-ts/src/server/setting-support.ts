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

/** Whether a top-level value is a table of settings. None of them can be null. */
const isSection = (value: unknown): value is Settings => typeof value === "object" && !Array.isArray(value);

/** Whether a setting is at its default. */
const isDefault = (value: unknown, fallback: unknown): boolean => JSON.stringify(value) === JSON.stringify(fallback);

/** The settings of one table that differ from `defaults`, named under `prefix`. */
function changedIn(table: Settings, defaults: Settings, prefix = ""): string[] {
  return Object.entries(table)
    .filter(([key, value]) => !isDefault(value, defaults[key]))
    .map(([key]) => `${prefix}${key}`);
}

/** Every setting of `config` that differs from its default. */
function changedSettings(config: Settings): string[] {
  // What a session is unless it says otherwise, as the defaults' own session has it.
  const [plainSession] = SERVER_CONFIG_DEFAULTS.sessions as readonly [Settings];
  return Object.entries(config).flatMap(([key, value]) => {
    if (key === "sessions") {
      return (value as Settings[]).flatMap((session) => changedIn(session, plainSession, "sessions."));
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
  for (const name of changedSettings(config)) {
    const { handling, reason } = SETTING_SUPPORT[name] as SettingSupport;
    if (handling === "refused") {
      refusals.push(`${name}: the TypeScript server does not implement this setting: ${reason}`);
    } else if (handling === "warned") {
      warnings.push({ setting: name, reason });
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
