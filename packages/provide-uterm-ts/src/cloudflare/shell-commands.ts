//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The commands of the shell that are about the deployment itself.
 *
 * Port of `kv`, `storage` and `sessions` from `provide.uterm.shell.commands`.
 * They are given what they need of the Worker, and neither its variables nor
 * its bindings: nothing that is typed here can ask for a secret.
 */

import type { ShellCommand } from "../shell/dispatcher.ts";
import { CYAN, DIM, errorMsg, fmtTable, infoMsg, PROMPT, RESET, successMsg } from "../shell/output.ts";
import { listKeys, listKvSessions, SESSION_KEY_PREFIX, type SessionRegistryKV, withoutSecrets } from "./registry.ts";
import { namesASession } from "./session-id.ts";
import type { NamedValues } from "./workerd.ts";

/** What the commands may do with the deployment. */
export interface ShellHost {
  /** The registry, if the deployment has one. */
  kv: SessionRegistryKV | undefined;
  /** What the object's own storage holds under names. The session's tables are none of it. */
  storage: NamedValues;
  /** End a session for good. @returns Whether there was one. */
  kill: (sessionId: string) => Promise<boolean>;
}

/** What somebody else wrote, without what a terminal would obey. */
const plain = (text: string): string => text.replace(/\p{Cc}/gu, "\uFFFD");

/** What an entry has in a column, if anything. */
const cell = (value: unknown): string => plain(String(value ?? "?"));

/** What a command says, with the prompt for the next one. */
const says = (text: string): string[] => [text + PROMPT];

/** The first word of an argument, and what follows it. */
function split(argument: string): [string, string] {
  const first = argument.replace(/\s.*/s, "");
  return [first, argument.slice(first.length).trim()];
}

/** Names, one in a line. */
const listed = (names: readonly string[], none: string): string[] =>
  says(names.length === 0 ? infoMsg(none) : names.map((name) => `  ${CYAN}${plain(name)}${RESET}\r\n`).join(""));

/** What is under a key. */
const shown = (key: string, value: string | undefined): string[] =>
  says(value === undefined ? infoMsg(`key not found: ${key}`) : `${DIM}${key}${RESET}\r\n${plain(value)}\r\n`);

/** The key of a session's entry, which may be given by the session's name alone. */
const keyOf = (name: string): string => (name.startsWith(SESSION_KEY_PREFIX) ? name : `${SESSION_KEY_PREFIX}${name}`);

/** `kv`: the entries of the sessions, without what their tunnels are opened with. */
async function kvCommand(kv: SessionRegistryKV, argument: string): Promise<string[]> {
  const [sub, rest] = split(argument);
  const [name, value] = split(rest);
  const key = keyOf(rest);
  switch (sub.toLowerCase()) {
    case "list":
      return listed(await listKeys(kv, SESSION_KEY_PREFIX), "no keys found");
    case "get": {
      if (rest === "") {
        return says(errorMsg("usage: kv get <key>"));
      }
      const entry = await kv.get(key);
      return shown(key, entry === null ? undefined : withoutSecrets(entry));
    }
    case "set":
      if (value === "") {
        return says(errorMsg("usage: kv set <key> <value>"));
      }
      await kv.put(keyOf(name), value);
      return says(successMsg(`set ${keyOf(name)}`));
    case "delete":
      if (rest === "") {
        return says(errorMsg("usage: kv delete <key>"));
      }
      await kv.delete(key);
      return says(successMsg(`deleted ${key}`));
    default:
      return says(errorMsg("usage: kv list | kv get <key> | kv set <key> <value> | kv delete <key>"));
  }
}

/** `storage`: what the object holds under names. */
async function storageCommand(storage: NamedValues, argument: string): Promise<string[]> {
  const [sub, name] = split(argument);
  switch (sub.toLowerCase()) {
    case "list":
      return listed([...(await storage.list()).keys()], "no storage keys found");
    case "get": {
      if (name === "") {
        return says(errorMsg("usage: storage get <key>"));
      }
      const value = await storage.get(name);
      return shown(name, typeof value === "string" ? value : JSON.stringify(value));
    }
    default:
      return says(errorMsg("usage: storage list | storage get <key>"));
  }
}

/** What `sessions` says of each. */
const HEADERS = ["session_id", "state", "type", "status"];

/** `sessions`: the ones there are, or the end of one. */
async function sessionsCommand({ kv, kill }: ShellHost, argument: string): Promise<string[]> {
  const [sub, id] = split(argument);
  if (sub === "kill") {
    if (!namesASession(id)) {
      return says(errorMsg("usage: sessions kill <session_id>"));
    }
    try {
      return says((await kill(id)) ? successMsg(`ended ${id}`) : errorMsg(`session not found: ${id}`));
    } catch (error) {
      return says(errorMsg(plain((error as Error).message)));
    }
  }
  const sessions = await listKvSessions({ SESSION_REGISTRY: kv });
  const rows = sessions.map(({ session_id, lifecycle_state, connector_type, connected }) => [
    cell(session_id),
    cell(lifecycle_state),
    cell(connector_type),
    connected ? "live" : "idle",
  ]);
  return says(rows.length === 0 ? infoMsg("no sessions found") : fmtTable(rows, HEADERS));
}

/** The commands that only a Worker has, in the place of the shell's own that say so. */
export function deploymentCommands(host: ShellHost): Record<string, ShellCommand> {
  const { kv, storage } = host;
  return {
    ...(kv === undefined ? {} : { kv: (argument) => kvCommand(kv, argument) }),
    sessions: (argument) => sessionsCommand(host, argument),
    storage: (argument) => storageCommand(storage, argument),
  };
}
