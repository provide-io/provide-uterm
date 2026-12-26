//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session's object answers over HTTP.
 *
 * Port of `provide.uterm.cloudflare.api.http_routes._dispatch` and `._session`.
 */

import { API_ROUTE_REGISTRY } from "../api-routes/index.ts";
import { extractPromptId } from "../hub/rest-helpers.ts";
import { pyStr } from "../pycompat/index.ts";
import { defaultRedactionRules, redactStructure, StreamRedactor } from "../redaction/index.ts";
import { dispatchApiRoute } from "./api-dispatch.ts";
import { TENANT_GIVEN } from "./body.ts";
import { downloadRecording, events, recording, recordingEntries, streamEvents, watchEvents } from "./event-routes.ts";
import { handleHijackRequest, setInputMode } from "./hijack-routes.ts";
import { jsonResponse, notFound } from "./http.ts";
import { recordFromOutside } from "./outsiders.ts";
import type { SessionMeta } from "./registry.ts";
import type { Session } from "./session.ts";
import {
  mayRead,
  Refusal,
  readPayload,
  requireAdmin,
  requireChange,
  type SessionHandler,
  type SessionRequest,
} from "./session-access.ts";
import { createWebhook, deleteWebhook, listWebhooks } from "./webhook-routes.ts";
import { endWithoutRight } from "./withdrawal.ts";
import { pollUntil, wallNow } from "./workerd.ts";

/** How long a worker has for an analysis, and how often is looked whether it is there. */
const ANALYSIS_TIMEOUT_MS = 5000;
const ANALYSIS_POLL_MS = 200;

const SEVERITIES: ReadonlySet<string> = new Set(["info", "warning", "high", "critical"]);

/** What an operator writes is stored, shown and sent on, so nothing secret may be in it. */
const NOTE_REDACTOR = new StreamRedactor(defaultRedactionRules());

/** What a session is, and how it is. */
function statusOf({ state, online }: Session): Record<string, unknown> {
  const { meta, workerId } = state;
  return {
    session_id: workerId,
    display_name: meta.display_name,
    created_at: meta.created_at,
    connector_type: meta.connector_type,
    lifecycle_state: state.lifecycle,
    input_mode: state.inputMode,
    connected: online,
    auto_start: false,
    tags: meta.tags,
    recording_enabled: true,
    recording_available: state.store.currentEventSeq(workerId) > 0,
    owner: meta.owner,
    tenant_id: meta.tenant_id,
    visibility: meta.visibility ?? "private",
    last_error: null,
    hijacked: state.hijack.session !== undefined,
  };
}

const status: SessionHandler = async ({ session, caller }) =>
  jsonResponse(caller.outsider ? recordFromOutside(statusOf(session)) : statusOf(session));

/** The last screen. */
const snapshot: SessionHandler = async ({ session: { state } }) =>
  jsonResponse({
    session_id: state.workerId,
    snapshot: state.snapshot ?? null,
    prompt_detected: state.snapshot?.prompt_detected ?? null,
    prompt_id: extractPromptId(state.snapshot) ?? null,
  });

/** What may be changed of a session: what it has to be, and what is said when it is not. */
const EDITABLE: Readonly<Record<string, { fits: (value: unknown) => boolean; error: string }>> = {
  display_name: {
    fits: (value) => typeof value === "string" && value.trim() !== "",
    error: "display_name must be a non-empty string",
  },
  tags: {
    fits: (value) => Array.isArray(value) && value.every((tag) => typeof tag === "string"),
    error: "tags must be a list of strings",
  },
  visibility: {
    fits: (value) => value === "public" || value === "operator" || value === "private",
    error: "visibility must be public, operator, or private",
  },
};

/** Change what the session is. */
const update: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session, request } = asked;
  const { state, entry } = session;
  const payload = await readPayload(request);
  if (Object.hasOwn(payload, "tenant_id")) {
    throw new Refusal(422, TENANT_GIVEN);
  }
  const fields = Object.entries(payload);
  const unsupported = fields.map(([name]) => name).filter((name) => !Object.hasOwn(EDITABLE, name));
  if (fields.length === 0 || unsupported.length > 0) {
    throw new Refusal(422, "unsupported session update fields", { fields: unsupported.sort() });
  }
  for (const [name, value] of fields) {
    const { fits, error } = EDITABLE[name] as (typeof EDITABLE)[string];
    if (!fits(value)) {
      throw new Refusal(422, error);
    }
  }
  // The session may be somebody's, whose description this one would replace.
  if (!state.described && entry.unreadable) {
    throw new Refusal(503, "registry_unavailable");
  }
  const changed: SessionMeta = { visibility: "private", ...state.meta, ...Object.fromEntries(fields) };
  state.learn({ ...changed, display_name: (changed.display_name as string).trim() });
  await endWithoutRight(session);
  await session.updateRegistry(null);
  return jsonResponse(statusOf(session));
};

/** End the session. */
const remove: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session } = asked;
  await session.delete();
  return jsonResponse({ ok: true, session_id: session.state.workerId, deleted: true });
};

/** Say whether there is a worker. An object cannot start one, but it can its own shell. */
const connect: SessionHandler = async (asked) => {
  requireChange(asked);
  await asked.session.startShell();
  if (!asked.session.online) {
    throw new Refusal(409, "no_worker");
  }
  return jsonResponse(statusOf(asked.session));
};

/** Send the worker away. */
const disconnect: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session } = asked;
  if (!(await session.dropWorker("disconnect requested"))) {
    await session.updateRegistry(false);
  }
  session.state.lifecycle = "stopped";
  return jsonResponse(statusOf(session));
};

/** Send the worker away, to come back by itself. */
const restart: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session } = asked;
  session.state.snapshot = undefined;
  await session.dropWorker("restart requested");
  await session.startShell();
  return jsonResponse({ ...statusOf(session), restarted: true });
};

/** Say who may type. */
const setMode: SessionHandler = async ({ session, request, caller }) => {
  requireAdmin(caller);
  return jsonResponse(await setInputMode(session, await readPayload(request)));
};

/** Forget the screen, and ask for a new one. */
const clear: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session } = asked;
  if (session.shell !== undefined) {
    await session.shell.clear();
  } else {
    session.state.snapshot = undefined;
    session.questions.screen();
  }
  return jsonResponse(statusOf(session));
};

/** Have the worker say what it makes of the screen. */
const analyze: SessionHandler = async (asked) => {
  requireChange(asked);
  const { session } = asked;
  const { state } = session;
  state.analysis = undefined;
  if (!session.questions.analysis()) {
    throw new Refusal(409, "no_worker");
  }
  await pollUntil(() => state.analysis !== undefined, ANALYSIS_TIMEOUT_MS, ANALYSIS_POLL_MS);
  return jsonResponse({ ok: true, analysis: state.analysis ?? null, worker_id: state.workerId });
};

/** What a field of a note says. One that is null is one that was left out. */
const noted = (payload: Record<string, unknown>, name: string): string => pyStr(payload[name] ?? "");

/** Make a note among the events. */
const annotate: SessionHandler = async (asked) => {
  requireChange(asked);
  const payload = await readPayload(asked.request);
  const label = noted(payload, "label").trim();
  if (label === "") {
    throw new Refusal(400, "label is required");
  }
  const severity = noted(payload, "severity") || "info";
  if (!SEVERITIES.has(severity)) {
    throw new Refusal(400, `invalid severity: ${severity}`);
  }
  const note = { type: "annotation", label, description: noted(payload, "description"), severity, ts: wallNow() };
  const { seq } = asked.session.publish(
    redactStructure(note, NOTE_REDACTOR.redact, { keyAware: true }) as Record<string, unknown>,
  );
  return jsonResponse({ ts: note.ts, seq });
};

/** What a session answers for, by capability. */
export const SESSION_CAPABILITIES: Readonly<Record<string, SessionHandler>> = {
  "sessions.get": status,
  "sessions.update": update,
  "sessions.delete": remove,
  "sessions.connect": connect,
  "sessions.disconnect": disconnect,
  "sessions.restart": restart,
  "sessions.set_mode": setMode,
  "sessions.clear": clear,
  "sessions.annotate": annotate,
  "sessions.analyze": analyze,
  "sessions.snapshot": snapshot,
  "sessions.events": events,
  "sessions.events_watch": watchEvents,
  "sessions.events_stream": streamEvents,
  "sessions.recording": recording,
  "sessions.recording_entries": recordingEntries,
  "sessions.recording_download": downloadRecording,
  "sessions.webhooks.create": createWebhook,
  "sessions.webhooks.list": listWebhooks,
  "sessions.webhooks.delete": deleteWebhook,
};

/** Answer a request about the session itself, for somebody who may see it. */
async function handleApiRequest(asked: SessionRequest): Promise<Response> {
  const { session, request, path, caller } = asked;
  const { workerId, meta } = session.state;
  const found = dispatchApiRoute(request.method, path, API_ROUTE_REGISTRY);
  // What is no route of the contract has no capability, and so no handler.
  const { capability, params } = found as { capability: string; params: Record<string, string> };
  const handler = SESSION_CAPABILITIES[capability];
  if (handler === undefined || params.session_id !== workerId) {
    return notFound(path);
  }
  if (!mayRead(caller, meta)) {
    throw new Refusal(403, "forbidden");
  }
  return await handler({ ...asked, params });
}

/** Answer somebody who was let in, and whose request is no other site's. */
export async function handleSessionRequest(asked: SessionRequest): Promise<Response> {
  try {
    return await (asked.path.startsWith("/api/") ? handleApiRequest(asked) : handleHijackRequest(asked));
  } catch (error) {
    if (error instanceof Refusal) {
      return error.response;
    }
    throw error;
  }
}
