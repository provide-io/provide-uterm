//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which files an agent may be started from.
 *
 * Port of `_validate_config_path` of `provide.uterm.manager.routes.spawn`. A
 * configuration decides what runs, so only one in the directory the operator
 * chose is taken, wherever a link in its path or in that of the directory leads.
 */

import { extname } from "node:path";
import { isBelow, realPath } from "../file-io/index.ts";

/** The variable that names the directory when the configuration does not. */
export const CONFIG_DIR_ENV = "UTERM_CONFIG_DIR";

/** A path that is refused. Its text is for the log: it holds where the directory is. */
export class ConfigPathRejectedError extends Error {
  /** Which rule was broken, for whoever asked. */
  readonly publicMessage: string;

  constructor(detail: string, publicMessage: string) {
    super(detail);
    this.publicMessage = publicMessage;
  }
}

/**
 * Where the configuration `path` really is.
 *
 * It is what an agent is to be started from: `path` as it was given may lead
 * somewhere else a moment later.
 *
 * @throws {ConfigPathRejectedError} When it is none, or not in `directory`.
 */
export function checkedConfigPath(path: string, directory: string): string {
  if (directory === "") {
    const why = "config dir is not configured; refusing to spawn from an unrestricted path";
    throw new ConfigPathRejectedError(why, why);
  }
  const real = realPath(path);
  if (![".yaml", ".yml"].includes(extname(real ?? path).toLowerCase())) {
    const why = "config_path must be a .yaml or .yml file";
    throw new ConfigPathRejectedError(`${why}: ${path}`, why);
  }
  const base = realPath(directory);
  if (real === undefined || base === undefined || !isBelow(real, base)) {
    throw new ConfigPathRejectedError(
      `config_path is outside config dir (${base ?? directory}): ${path}`,
      "config_path is outside the spawn config dir",
    );
  }
  return real;
}
