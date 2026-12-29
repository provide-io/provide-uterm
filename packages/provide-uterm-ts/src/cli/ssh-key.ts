//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts ssh-key`: the keys you log in with through an SSH gateway.
 *
 * Port of the Python module `provide.uterm.cli.ssh_key`.
 */

import { closeSync, openSync, readSync } from "node:fs";
import { homedir } from "node:os";
import { parse } from "node:path";
import { parseArgs } from "node:util";
import { SERVER_HOST, SERVER_PORT } from "../defaults/index.ts";
import { agentFor, ask, NoAnswerError } from "../gateway/server-client.ts";
import {
  cleanName,
  isSafeOrigin,
  MAX_KEY_LINE_BYTES,
  type PublicKey,
  parsePublicKey,
  passAudience,
  withoutControls,
} from "../sshlogin/index.ts";
import { type Command, type Group, parsed, type Surroundings, UsageError } from "./command.ts";
import { resolveToken } from "./share.ts";
import { shareEnvironment } from "./tunnel-common.ts";

const DEFAULT_SERVER = `http://${SERVER_HOST}:${SERVER_PORT}`;
const ROLES: readonly string[] = ["viewer", "operator", "admin"];
const DAY_S = 86_400;

const TEXT = { type: "string" } as const;
/** What each action takes. */
const ACCOUNT = {
  server: { ...TEXT, short: "s", default: DEFAULT_SERVER },
  ca: TEXT,
  token: TEXT,
  "token-file": TEXT,
} as const;
const ACCOUNT_USAGE = "    [--server URL] [--ca FILE] [--token TOKEN] [--token-file FILE]";
const ADD_OPTIONS = { ...ACCOUNT, name: TEXT, subject: TEXT, role: TEXT, days: TEXT } as const;
const LIST_OPTIONS = { ...ACCOUNT, all: { type: "boolean", default: false } } as const;

interface ServerOptions {
  server: string;
  ca?: string | undefined;
  token?: string | undefined;
  "token-file"?: string | undefined;
}

/** One key, as the server shows it. */
interface ShownKey {
  fingerprint: string;
  name: string;
  subject_id: string;
  tenant_id: string | null;
  role: string;
  expires_at: number | null;
  refused: string | null;
}

/** What the server at `options.server` answers whoever holds the token; an answer that refuses is an error. */
async function askServer(
  options: ServerOptions,
  { env }: Surroundings,
  method: string,
  path = "",
  json?: unknown,
): Promise<unknown> {
  const { server, token: given, "token-file": tokenFile } = options;
  const token = resolveToken({ server, token: given, tokenFile }, shareEnvironment(env));
  if (token === undefined || token === "") {
    throw new Error("sign in first: give --token or --token-file");
  }
  const origin = passAudience(server);
  if (!isSafeOrigin(origin)) {
    throw new Error("the server's address must be https, unless its host is loopback");
  }
  const url = `${origin}${new URL(server).pathname.replace(/(?<!\/)\/+$/, "")}/api/ssh-keys${path}`;
  const question = { method, url, authorization: `Bearer ${token}`, ...(json !== undefined && { json }) };
  let answer: { status: number; body: unknown };
  try {
    answer = await ask(agentFor(origin, options.ca), question);
  } catch (error) {
    throw error instanceof NoAnswerError ? new Error(`${origin} does not answer`) : error;
  }
  const { status, body } = answer;
  if (status === 200) {
    return body;
  }
  if (status === 404 && method !== "DELETE") {
    throw new Error("this server has no SSH gateway");
  }
  const { detail } = (body ?? {}) as { detail?: unknown };
  const said = typeof detail === "string" && detail !== "" ? detail : `the server answers ${status}`;
  throw new Error(withoutControls(said));
}

/** The line in the file at `path`, once it is known to be a public key: a private one never leaves this machine. */
function readKey(path: string): { line: string; key: PublicKey } {
  const room = Buffer.alloc(MAX_KEY_LINE_BYTES + 1);
  const file = openSync(path.replace(/^~(?=\/|$)/, homedir()), "r");
  let line: string;
  try {
    line = room.toString("utf8", 0, readSync(file, room));
  } finally {
    closeSync(file);
  }
  try {
    return { line, key: parsePublicKey(line) };
  } catch (error) {
    throw new Error(`${path}: ${(error as Error).message}`);
  }
}

const dayOf = (seconds: number) => new Date(seconds * 1000).toISOString().slice(0, 10);

/** Why a key opens nothing, for whoever looks at it. */
function complaintOf(refused: string | null): string {
  const complaints: Readonly<Record<string, string>> = {
    idle_key: "; NOT GOOD until its holder signs in",
    expired_key: "; EXPIRED",
  };
  return refused === null ? "" : (complaints[refused] ?? `; ${refused}`);
}

function show(keys: readonly ShownKey[], { print }: Surroundings): void {
  if (keys.length === 0) {
    print("no keys");
  }
  for (const key of keys) {
    const until = key.expires_at === null ? "" : `, until ${dayOf(key.expires_at)}`;
    const tenant = key.tenant_id === null ? "" : ` of ${key.tenant_id}`;
    print(withoutControls(`${key.fingerprint}  ${key.name}`));
    print(withoutControls(`    ${key.subject_id}${tenant} (${key.role})${until}${complaintOf(key.refused)}`));
  }
}

/** The one thing that an action is given. */
function theOnly(name: string, positionals: readonly string[]): string {
  const [first, ...more] = positionals;
  if (first === undefined || more.length > 0) {
    throw new UsageError(`one ${name} is needed`);
  }
  return first;
}

async function add(argv: readonly string[], surroundings: Surroundings): Promise<number> {
  const { values, positionals } = parsed(() =>
    parseArgs({ args: [...argv], options: ADD_OPTIONS, allowPositionals: true }),
  );
  const file = theOnly("FILE", positionals);
  const { name, subject, role, days } = values;
  if (role !== undefined && !ROLES.includes(role)) {
    throw new UsageError(`--role must be ${ROLES.join(", ")}, got ${JSON.stringify(role)}`);
  }
  if (days !== undefined && !/^\d{1,6}$/.test(days)) {
    throw new UsageError(`--days must be a whole number, got ${JSON.stringify(days)}`);
  }
  const { line, key } = readKey(file);
  const comment = line.trim().replace(/^\S+\s+\S+\s*/, "");
  const given = [subject, role, days];
  const isForSomebody = given.some((value) => value !== undefined);
  if (isForSomebody && given.includes(undefined)) {
    throw new Error("a key for somebody else needs --subject, --role and --days");
  }
  const added = await askServer(values, surroundings, "POST", "", {
    public_key: key.text,
    name: name || cleanName(comment) || parse(file).name,
    ...(isForSomebody && { subject, role, expires_in_s: Number(days) * DAY_S }),
  });
  show([added as ShownKey], surroundings);
  return 0;
}

async function list(argv: readonly string[], surroundings: Surroundings): Promise<number> {
  const { values } = parsed(() => parseArgs({ args: [...argv], options: LIST_OPTIONS }));
  show((await askServer(values, surroundings, "GET", values.all ? "?all=true" : "")) as ShownKey[], surroundings);
  return 0;
}

async function remove(argv: readonly string[], surroundings: Surroundings): Promise<number> {
  const { values, positionals } = parsed(() =>
    parseArgs({ args: [...argv], options: ACCOUNT, allowPositionals: true }),
  );
  const named = theOnly("KEY", positionals);
  const fingerprint = named.startsWith("SHA256:") ? named : readKey(named).key.fingerprint;
  await askServer(values, surroundings, "DELETE", `/${encodeURIComponent(fingerprint)}`);
  surroundings.print(withoutControls(`removed ${fingerprint}`));
  return 0;
}

const ADD: Command = {
  usage: [
    "usage: uterm-ts ssh-key add FILE [--name NAME] [--subject SUBJECT --role viewer|operator|admin --days DAYS]",
    ACCOUNT_USAGE,
  ].join("\n"),
  options: ADD_OPTIONS,
  run: add,
};
const LIST: Command = {
  usage: `usage: uterm-ts ssh-key list [--all]\n${ACCOUNT_USAGE}`,
  options: LIST_OPTIONS,
  run: list,
};
const REMOVE: Command = {
  usage: `usage: uterm-ts ssh-key remove KEY\n${ACCOUNT_USAGE}`,
  options: ACCOUNT,
  run: remove,
};

export const SSH_KEY: Group = {
  actions: new Map([
    ["add", ADD],
    ["list", LIST],
    ["remove", REMOVE],
  ]),
};
