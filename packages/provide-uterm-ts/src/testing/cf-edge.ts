//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The Worker in front of the sessions, for tests that run without workerd. */

import * as entry from "../cloudflare/entry.ts";
import type { WorkerEnv } from "../cloudflare/index.ts";
import { FakeRegistry } from "./cf-durable-object.ts";
import { type Asked, ENV, request, tokenFor } from "./cf-session.ts";

/** A deployment of the Worker, with the objects it asked for. */
export class Edge {
  readonly kv = new FakeRegistry();
  readonly asked: Array<{ name: string; request: Request }> = [];
  readonly env: WorkerEnv;
  /** What the objects answer. */
  answer: (request: Request) => Promise<Response> = async () => Response.json({ from: "object" });

  constructor(settings: Record<string, unknown> = {}) {
    this.env = {
      ...ENV,
      SESSION_REGISTRY: this.kv,
      SESSION_RUNTIME: {
        idFromName: (name) => name,
        get: (id) => ({
          fetch: (asked) => {
            this.asked.push({ name: String(id), request: asked });
            return this.answer(asked);
          },
        }),
      },
      ...settings,
    };
  }

  async ask(path: string, asked: Asked = {}): Promise<Response> {
    return await entry.default.fetch(request(path, asked), this.env);
  }

  /** Ask, and say what came back. */
  async told(path: string, asked: Asked = {}): Promise<unknown> {
    const response = await this.ask(path, asked);
    return [response.status, await response.json()];
  }
}

/** A caller with these roles, called after the first. */
export const as = async (...roles: string[]): Promise<Asked> => ({
  token: await tokenFor(`${roles[0] ?? "nobody"}-1`, roles),
});
