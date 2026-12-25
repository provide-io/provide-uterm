//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The environment of the program a session runs.
 *
 * Port of `provide.uterm.pty.environment`. Whoever may type in the session can
 * read all of it. The server's own holds signing keys, bearer tokens and API
 * keys, so of it a program gets only what is named here. No rule may let a
 * `UTERM_*` name through.
 */

import type { ResolvedUser } from "./uid-map.ts";

type Environment = Readonly<Record<string, string | undefined>>;

const FROM_THE_SERVER: ReadonlySet<string> = new Set([
  "PATH",
  "LANG",
  "TZ",
  "TMPDIR",
  "TMP",
  "TEMP",
  "TERM",
  // Windows: a program may not start, or not find its libraries, without.
  "SYSTEMROOT",
  "SYSTEMDRIVE",
  "COMSPEC",
  "WINDIR",
  "APPDATA",
  "LOCALAPPDATA",
  "USERPROFILE",
]);
const OF_THE_USER: ReadonlySet<string> = new Set(["HOME", "SHELL", "USER", "LOGNAME"]);

/** What a program's environment is made of besides the server's. */
export interface ChildEnvironmentParts {
  /** What a PAM login gives. */
  pam?: Environment | undefined;
  /** Whom the program runs as, if that is not the server's own user. */
  user?: Pick<ResolvedUser, "home" | "shell" | "name"> | undefined;
  /** The `env` of the session's configuration. */
  configured?: Environment | undefined;
  captureSocket?: string | undefined;
  captureLibrary?: string | undefined;
  platform?: string | undefined;
}

/** The environment of a session's program; what comes later wins. */
export function childEnvironment(server: Environment, parts: ChildEnvironmentParts = {}): Record<string, string> {
  const { user, captureSocket, captureLibrary } = parts;
  const child: Record<string, string> = {};
  const add = (from: Environment | undefined, admits: (name: string) => boolean = () => true): void => {
    for (const [name, value] of Object.entries(from ?? {})) {
      if (value !== undefined && admits(name)) {
        child[name] = value;
      }
    }
  };
  add(server, (name) => FROM_THE_SERVER.has(name) || name.startsWith("LC_"));
  add(parts.pam);
  if (user === undefined) {
    add(server, (name) => OF_THE_USER.has(name));
  } else {
    add({ HOME: user.home, SHELL: user.shell, USER: user.name, LOGNAME: user.name });
  }
  add(parts.configured);
  if (captureSocket !== undefined) {
    add({ UTERM_CAPTURE_SOCKET: captureSocket });
    if (parts.platform === "darwin" && captureLibrary !== undefined) {
      add({ DYLD_INSERT_LIBRARIES: captureLibrary, DYLD_FORCE_FLAT_NAMESPACE: "1" });
    } else {
      add({ LD_PRELOAD: captureLibrary });
    }
  }
  return child;
}
