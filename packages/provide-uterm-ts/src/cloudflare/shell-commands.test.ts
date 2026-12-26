//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the commands about the deployment say, line by line as the reference does. */

import { expect, it } from "vitest";
import { CommandDispatcher } from "../shell/dispatcher.ts";
import { FakeRegistry } from "../testing/cf-durable-object.ts";
import { loadGolden } from "../testing/golden.ts";
import { deploymentCommands } from "./shell-commands.ts";

interface Row {
  name: string;
  line: string;
  output: string[];
}

const golden = loadGolden<{
  registry: (Row & { stored: string })[];
  kills: (Row & { ended: boolean | string; asked: string[] })[];
  listings: (Row & { sessions?: Record<string, unknown>[]; keys?: string[] })[];
}>("dispatcher_golden.json");

/** What is said to a line over a registry with these entries. */
async function said(line: string, entries: [string, string][], kill = async (_id: string) => true): Promise<unknown> {
  const kv = new FakeRegistry();
  for (const [key, value] of entries) {
    kv.entries.set(key, value);
  }
  const storage = { get: async () => undefined, list: async () => new Map<string, unknown>() };
  return await new CommandDispatcher({ commands: deploymentCommands({ kv, storage, kill }) }).dispatch(line);
}

it.each(golden.registry)("an entry: $name", async ({ line, stored, output }) => {
  expect(await said(line, [["session:s1", stored]])).toEqual(output);
});

it.each(golden.listings)("a list: $name", async ({ line, sessions, keys, output }) => {
  const entries = sessions?.map((entry) => [`session:${entry.session_id}`, JSON.stringify(entry)] as [string, string]);
  expect(await said(line, entries ?? (keys as string[]).map((key) => [key, "{}"]))).toEqual(output);
});

it.each(golden.kills)("an end: $name", async ({ line, ended, asked, output }) => {
  const ids: string[] = [];
  const kill = async (id: string) => {
    ids.push(id);
    if (typeof ended === "string") {
      throw new Error(ended);
    }
    return ended;
  };
  expect([await said(line, [], kill), ids]).toEqual([output, asked]);
});
