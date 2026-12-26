//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Logging in through an SSH gateway, held to `gatewaylogin_golden.json`. */

import { describe, expect, it } from "vitest";
import { anonymousPrincipal, type ServerPrincipal } from "../serverauth/index.ts";
import { type GatewayConfig, normalizeDocument } from "../serverconfig/index.ts";
import { legibleFingerprints } from "../sshlogin/index.ts";
import { loadGolden, must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { serve } from "../testing/served.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { FakeSocket } from "../testing/socket-harness.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { type GatewayBounds, gatewaysComplaint } from "./config-guards.ts";
import { gatewayLoginsOf } from "./gateways.ts";
import { isOrdinarySignIn } from "./ssh-keys.ts";

type Document = Record<string, unknown>;

interface Step {
  what: string;
  at: number;
  method?: string;
  path?: string;
  person?: { subject: string; role: string; tenant: string | null };
  authorization?: string[];
  others?: Record<string, string>;
  body?: Document;
  keep?: string;
  socket?: string;
  says?: Document;
  answer?: unknown;
  closed: unknown[];
  audit: Document[];
}

const { startup, sign_ins, scenarios } = loadGolden<{
  startup: { name: string; config: Record<string, Document>; moved: boolean; error: string | null }[];
  sign_ins: {
    name: string;
    principal: Omit<ServerPrincipal, "scopes" | "link"> & { scopes: string[]; link: string | null };
    ordinary: boolean;
  }[];
  scenarios: { name: string; started_at: number; auth: Document; sessions: Document[]; steps: Step[] }[];
}>("gatewaylogin_golden.json");

describe("a server with gateways", () => {
  it.each(startup)("is told what it lacks: $name", ({ config, moved, error }) => {
    const { server = {}, auth = {}, control_plane = {} } = normalizeDocument(config) as Record<string, Document>;
    const bounds = {
      auth,
      server,
      control_plane: { backend: "memory", database_url: null, ...control_plane },
    } as unknown as GatewayBounds;
    const written = Boolean(server.public_base_url) && !moved;
    expect(gatewaysComplaint(bounds, String(server.host).toLowerCase(), written) ?? null).toBe(error);
  });

  const auth = { ...HEADER_AUTH.auth, gateways: must(scenarios[0], "a scenario").auth.gateways as GatewayConfig[] };
  const document = { auth, server: { public_base_url: "https://uterm.example.com" } };

  it("is refused by what starts it", () => {
    expect(() => bootstrapServer({ document })).not.toThrow();
    expect(() => bootstrapServer({ document, address: {} })).not.toThrow();
    for (const options of [{ document: { auth } }, { document, address: { port: 9 } }]) {
      expect(() => bootstrapServer(options)).toThrow(/^auth\.gateways needs server\.public_base_url written out/);
    }
  });
});

it.each(sign_ins)("somebody signs in as themselves, or does not: $name", ({ principal, ordinary }) => {
  const { scopes, link, ...said } = principal;
  const whole = {
    ...anonymousPrincipal(),
    ...said,
    scopes: new Set(scopes),
    link: link === null ? undefined : { ...anonymousPrincipal(), subject_id: link },
  };
  expect(isOrdinarySignIn(whole)).toBe(ordinary);
});

/** The headers of a step. One that is there twice is sent twice. */
function headersOf({ authorization = [], person, others = {} }: Step): Headers {
  const headers = new Headers({ "content-type": "application/json", ...others });
  for (const one of authorization) {
    headers.append("authorization", one);
  }
  if (person !== undefined) {
    headers.set("x-uterm-principal", person.subject);
    headers.set("x-uterm-role", person.role);
  }
  if (person?.tenant) {
    headers.set("x-uterm-tenant", person.tenant);
  }
  return headers;
}

it.each(scenarios)("$name", async ({ started_at, auth, sessions, steps }) => {
  let now = started_at;
  const { logger, lines, events } = recording();
  const { server, app } = built(() =>
    serve(
      sessions,
      { auth: { ...HEADER_AUTH.auth, ...auth }, server: { public_base_url: "https://uterm.example.com" } },
      { now: () => now, logger },
    ),
  );
  const kept = new Map<string, FakeSocket>();

  async function open(step: Step): Promise<unknown> {
    const request = new Request(`http://127.0.0.1${step.path}`, { headers: headersOf(step) });
    const opened = await server.app.upgrade(request);
    if (opened instanceof Response) {
      return { refused: opened.status };
    }
    const socket = new FakeSocket().serve(opened);
    await expect.poll(() => socket.closed ?? socket.received[0]).toBeDefined();
    if (socket.closed !== undefined) {
      return socket.closed;
    }
    if (step.keep === undefined) {
      await socket.leave();
    } else {
      kept.set(step.keep, socket);
    }
    return { role: socket.received[0]?.role };
  }

  async function say(step: Step): Promise<unknown> {
    const socket = must(kept.get(step.socket as string), "a socket");
    socket.say(step.says as Document);
    await expect.poll(() => socket.of("error")).toHaveLength(1);
    return socket.of("error")[0];
  }

  async function closed(): Promise<unknown[]> {
    await gatewayLoginsOf(app)?.recheck();
    const ended = [...kept].filter(([, socket]) => socket.closed !== undefined);
    for (const [name, socket] of ended) {
      kept.delete(name);
      await socket.leave();
    }
    return ended.map(([socket, { closed: how }]) => ({ socket, ...how }));
  }

  for (const step of steps) {
    now = step.at;
    lines.length = 0;
    let answer: unknown;
    if (step.method === "WS") {
      answer = await open(step);
    } else if (step.method !== undefined) {
      const init = {
        method: step.method,
        headers: headersOf(step),
        ...(step.body && { body: JSON.stringify(step.body) }),
      };
      const response = await server.app.handle(new Request(`http://127.0.0.1${step.path}`, init));
      answer = { status: response.status, body: await response.json() };
    } else if (step.says !== undefined) {
      answer = await say(step);
    }
    const ended = await closed();
    const audit = events("audit_event")
      .filter(({ action }) => /^(?:gateway|ssh_key)\./.test(String(action)))
      .map(({ action, principal, session_id, tenant_id, session_tenant_id, detail }) => ({
        action,
        principal,
        session_id,
        tenant_id,
        ...(String(action).startsWith("gateway.") && { session_tenant_id }),
        detail,
      }));
    expect({ what: step.what, answer, closed: ended, audit }).toEqual({
      what: step.what,
      answer: step.answer,
      closed: step.closed,
      // A log line has a part of each fingerprint.
      audit: JSON.parse(legibleFingerprints(JSON.stringify(step.audit))),
    });
  }
  for (const socket of kept.values()) {
    await socket.leave();
  }
});
