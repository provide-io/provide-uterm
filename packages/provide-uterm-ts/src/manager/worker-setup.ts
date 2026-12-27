//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a worker is started with: its kind, its environment and its configuration.
 *
 * Port of the parts of `provide.uterm.manager.process_impl` that decide it.
 */

import { readFileSync, statSync } from "node:fs";
import {
  boolYaml11Tag,
  floatYaml11Tag,
  intYaml11Tag,
  loadAll,
  NOT_RESOLVED,
  type ScalarTagDefinition,
  YAML11_SCHEMA,
} from "js-yaml";
import { pyRepr, pyStr } from "../pycompat/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { isRecord } from "./agent.ts";
import type { Fleet } from "./fleet.ts";
import type { WorkerKind } from "./plugins.ts";
import { scopeWorkerTokens } from "./supervision.ts";

/** The largest configuration that is read. */
const MAX_CONFIG_BYTES = 1024 * 1024;

const DEFAULT_WORKER_TYPE = "default";

/** What every worker inherits, besides what begins with the prefix. */
const PASSED_ON: ReadonlySet<string> = new Set([
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "SHELL",
  "LANG",
  "LC_ALL",
  "LC_CTYPE",
  "LC_MESSAGES",
  "TMPDIR",
  "TMP",
  "TEMP",
  "PYTHONPATH",
  "PYTHONHOME",
  "VIRTUAL_ENV",
  // Without these, programs of Windows fail in ways of their own.
  "SYSTEMROOT",
  "SYSTEMDRIVE",
  "COMSPEC",
  "WINDIR",
  "APPDATA",
  "LOCALAPPDATA",
  "USERPROFILE",
]);

/** What YAML 1.1 takes for a flag or a number, and the reference's reader for text: `y`, `+.5` and `08:30`. */
const TEXT_AFTER_ALL = /^(?:[yYnN]|[-+]\.\d.*|\._.*|[-+]?0[\d_]*(?::\d+)+)$/;

/** `tag` without what the reference takes for text. */
function asInReference<T>(tag: ScalarTagDefinition<T>): ScalarTagDefinition<T> {
  return {
    ...tag,
    resolve: (source, isExplicit, name) =>
      !isExplicit && TEXT_AFTER_ALL.test(source) ? NOT_RESOLVED : tag.resolve(source, isExplicit, name),
  };
}

const SCHEMA = YAML11_SCHEMA.withTags(
  asInReference(boolYaml11Tag),
  asInReference(intYaml11Tag),
  asInReference(floatYaml11Tag),
);

/** How the workers of a batch are to name themselves. */
export interface Naming {
  style: string;
  base: string;
}

/** The configuration of an agent. */
export interface WorkerConfig {
  workerType: string;
  raw: Record<string, unknown>;
}

/**
 * Read a configuration, which is YAML as the reference reads it.
 *
 * @throws When it is not.
 */
export function parseWorkerConfig(text: string): WorkerConfig {
  const documents = loadAll(text, { schema: SCHEMA, json: true });
  if (documents.length > 1) {
    throw new Error("more than one document");
  }
  const raw = documents[0] ?? {};
  if (!isRecord(raw)) {
    throw new Error("not a mapping");
  }
  return { workerType: raw.worker_type ? pyStr(raw.worker_type) : DEFAULT_WORKER_TYPE, raw };
}

/** The configuration at `path`. One that cannot be read says nothing, and is logged. */
export function readWorkerConfig(path: string, { logger }: Pick<Fleet, "logger">): WorkerConfig {
  try {
    if (statSync(path).size > MAX_CONFIG_BYTES) {
      throw new Error("too large");
    }
    return parseWorkerConfig(readFileSync(path, "utf8"));
  } catch (error) {
    // Only the name of the error: a parser quotes what it did not understand, which may be a password.
    logger.warn({ config_path: path, error: diagnosticCode(error) }, "worker_type_read_failed");
    return { workerType: DEFAULT_WORKER_TYPE, raw: {} };
  }
}

/**
 * The kind of worker that is called `workerType`. The only one there is may go without a name.
 *
 * @throws {Error} When there is none.
 */
export function workerKind(
  workers: Readonly<Record<string, WorkerKind>>,
  workerType: string,
  configPath: string,
): WorkerKind {
  const names = Object.keys(workers);
  const only = names.length === 1 && workerType === DEFAULT_WORKER_TYPE ? names[0] : undefined;
  const name = Object.hasOwn(workers, workerType) ? workerType : only;
  if (name === undefined) {
    const known = names.sort().map(pyRepr).join(", ");
    throw new Error(`Unknown worker_type ${pyRepr(workerType)} in ${configPath}. Registered: [${known}]`);
  }
  return workers[name] as WorkerKind;
}

/** The environment of the worker of agent `agentId`: what it may see of the manager's, and what its kind adds. */
export function workerEnvironment(
  fleet: Fleet,
  agentId: string,
  kind: WorkerKind,
  raw: Record<string, unknown>,
  { style, base }: Naming,
): Record<string, string> {
  const { config, options } = fleet;
  const prefix = config.worker_env_prefix;
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(options.env ?? process.env)) {
    if (value !== undefined && (PASSED_ON.has(name) || name.startsWith(prefix))) {
      env[name] = value;
    }
  }
  const { auth_token_env_var: operatorVar, auth_worker_token_env_var: workerVar } = config;
  scopeWorkerTokens(env, agentId, fleet.variable(workerVar), { operatorVar, workerVar });
  if (style !== "") {
    env[`${prefix}NAME_STYLE`] = style;
  }
  if (base !== "") {
    env[`${prefix}NAME_BASE`] = base;
  }
  const agent = fleet.agents.get(agentId);
  if (agent !== undefined) {
    kind.configureEnv?.(env, agent, raw);
  }
  return env;
}
