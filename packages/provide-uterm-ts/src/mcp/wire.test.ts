//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { createMcpServer } from "./index.ts";

interface Call {
  name: string;
  tool: string;
  args: Record<string, unknown>;
  ok: boolean;
  data: unknown;
  result: { resultType: "complete"; structuredContent: unknown; content: [{ text: string }] };
  requests: unknown[];
  error?: string;
  issues?: { loc: string; type: string; msg: string }[];
}
const corpus = loadGolden<{
  calls: Call[];
  arguments: Call[];
  tools: { name: string; inputSchema: { properties: Record<string, unknown> } }[];
}>("mcpwire_golden.json");

async function connect(row?: Pick<Call, "ok" | "data">) {
  const requests: unknown[] = [];
  const server = createMcpServer(
    {
      async request(method, path, { json, params }) {
        requests.push({
          method,
          path,
          query: Object.entries(params ?? {}).map(([k, v]) => [k, String(v)]),
          body: json ?? null,
        });
        if (!row) throw new Error("unexpected request");
        return {
          status: row.ok ? 200 : (row.data as { ok?: boolean })?.ok === false ? 202 : 503,
          json: () => row.data,
          text: "",
        };
      },
    },
    row ? { subjectId: "operator", roles: ["admin"] } : undefined,
  );
  const client = new Client({ name: "replay", version: "1" });
  const [a, b] = InMemoryTransport.createLinkedPair();
  await server.connect(a);
  await client.connect(b);
  return { client, requests };
}

it("publishes the Python tool list in argument order", async () => {
  const { client, requests } = await connect();
  try {
    const { tools } = await client.listTools();
    expect(tools).toEqual(corpus.tools);
    for (const [index, tool] of tools.entries())
      expect(Object.keys(tool.inputSchema.properties ?? {})).toEqual(
        Object.keys(corpus.tools[index]?.inputSchema.properties ?? {}),
      );
    const refusal = await client.callTool({ name: "hijack_begin", arguments: { worker_id: "w-1" } });
    expect(refusal.structuredContent).toMatchObject({ error: "authorization_denied" });
    expect(requests).toEqual([]);
  } finally {
    await client.close();
  }
});

it.each([...corpus.calls, ...corpus.arguments])("$name", async (row) => {
  const { client, requests } = await connect(row);
  try {
    const result = await client.callTool({ name: row.tool, arguments: row.args });
    expect(requests).toEqual(row.requests);
    const [{ text }] = result.content as [{ text: string }];
    if (row.error) {
      expect(result.isError).toBe(true);
      expect(result.resultType).toBe("complete");
      expect(text).toBe(row.error + (row.issues ?? []).map((i) => `\n${i.loc}\n  ${i.msg} [type=${i.type}]`).join(""));
    } else {
      expect(result.isError).toBe(false);
      expect(result.resultType).toBe(row.result.resultType);
      expect(result.structuredContent).toEqual(row.result.structuredContent);
      expect(result.content).toHaveLength(1);
      expect(JSON.parse(text)).toEqual(JSON.parse(row.result.content[0].text));
      // Python retains the .0 on integral floats. Check compact encoding
      // separately so a pretty-printed response cannot pass on shape alone.
      expect(text).toBe(JSON.stringify(result.structuredContent));
    }
  } finally {
    await client.close();
  }
});

it("distinguishes omitted arguments from missing required fields", async () => {
  const { client, requests } = await connect();
  try {
    const result = await client.callTool({ name: "session_status" });
    expect(result.isError).toBe(true);
    expect(result.content).toEqual([{ type: "text", text: expect.stringContaining("session_id\n  Field required") }]);
    expect(requests).toEqual([]);
  } finally {
    await client.close();
  }
});

it("bounds a negative infinite watch time before asking the server", async () => {
  const { client, requests } = await connect({ ok: true, data: { events: [] } });
  try {
    const result = await client.callTool({
      name: "session_watch",
      arguments: { session_id: "s-1", timeout_s: "-Infinity" },
    });
    expect(result.structuredContent).toEqual({ success: true, events: [] });
    expect(requests).toEqual([
      {
        method: "GET",
        path: "/api/sessions/s-1/events/watch",
        query: [
          ["timeout_ms", "100"],
          ["max_events", "50"],
        ],
        body: null,
      },
    ]);
  } finally {
    await client.close();
  }
});
