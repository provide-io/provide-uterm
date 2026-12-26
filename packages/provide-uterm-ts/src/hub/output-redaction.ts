//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What an output policy leaves of a frame before a browser is sent it.
 *
 * Port of `provide.uterm.server.bridge.hub.router_redaction` and of the
 * router's `redact_snapshot_for_recipient`.
 *
 * The rules belong to the recipient, so they are asked for per browser and
 * never applied to what the hub stores. A policy that cannot be read raises
 * out of here: the frame is then sent to nobody rather than sent as it stands.
 */

import { pyStr } from "../pycompat/index.ts";
import { type RedactionRule, redactStructure, StreamRedactor } from "../redaction/index.ts";
import { onlyWatches } from "./browser-frames.ts";
import type { BrowserRole, Connection } from "./models.ts";

/** Who a frame is about to be sent to. */
export interface OutputRecipient {
  workerId: string;
  ws: Connection;
  /** Nothing when the browser has already left. */
  role: BrowserRole | undefined;
}

/** The redaction rules in force for one recipient; none means as it stands. */
export type OutputRules = (recipient: OutputRecipient) => Promise<readonly RedactionRule[]>;

/** The frames that carry what the terminal printed. */
const OUTPUT_FRAME_TYPES: ReadonlySet<unknown> = new Set(["term", "snapshot", "analysis"]);

/** Whether an output policy has anything to say about `message`. */
export function carriesOutput(message: Record<string, unknown>): boolean {
  return OUTPUT_FRAME_TYPES.has(message.type);
}

/** A copy of `message` with the fields that carry terminal output redacted. */
export function redactFrameFields(
  message: Record<string, unknown>,
  rules: readonly RedactionRule[],
): Record<string, unknown> {
  const { redact } = new StreamRedactor(rules);
  const text = (key: string): string => redact(pyStr(message[key] ?? ""));
  // Whatever is there and not text: the prompt that matched is nested, and an
  // analysis may carry structure. An absent field stays absent.
  const nested = (key: string): Record<string, unknown> =>
    Object.hasOwn(message, key) ? { [key]: redactStructure(message[key], redact) } : {};
  switch (message.type) {
    case "term":
      return { ...message, data: text("data") };
    case "snapshot":
      return { ...message, screen: text("screen"), ...nested("raw_tail"), ...nested("prompt_detected") };
    case "analysis":
      return { ...message, formatted: text("formatted"), ...nested("raw") };
    default:
      return message;
  }
}

/**
 * `message` as `recipient` may read it.
 *
 * @param type What `message` is, where the caller knows better than the
 *   message: a stored screen need not say, and would otherwise go unredacted.
 */
export async function redactForRecipient(
  outputRules: OutputRules | undefined,
  message: Record<string, unknown>,
  recipient: OutputRecipient,
  type: unknown = message.type,
): Promise<Record<string, unknown>> {
  if (outputRules === undefined) {
    return message;
  }
  const rules = await outputRules(recipient);
  return rules.length === 0 ? message : redactFrameFields({ ...message, type }, rules);
}

/** `texts` as `recipient` may read them: what was on a screen, and is no frame any more. */
export async function redactTextsForRecipient(
  outputRules: OutputRules | undefined,
  texts: readonly string[],
  recipient: OutputRecipient,
): Promise<readonly string[]> {
  const rules = (await outputRules?.(recipient)) ?? [];
  const { redact } = new StreamRedactor(rules);
  return rules.length === 0 ? texts : texts.map(redact);
}

/** The events that carry what the terminal showed, or somebody's words about it. */
const CONTENT_EVENT_TYPES: ReadonlySet<unknown> = new Set([...OUTPUT_FRAME_TYPES, "annotation"]);

/** A copy of `event` with its content redacted, as the frame it records would be. */
function redactEvent(event: Record<string, unknown>, rules: readonly RedactionRule[]): Record<string, unknown> {
  if (!CONTENT_EVENT_TYPES.has(event.type)) {
    return event;
  }
  const data = event.data as Record<string, unknown>;
  if (event.type === "annotation") {
    // No field of one is known to be harmless, so every string in it goes through.
    return { ...event, data: redactStructure(data, new StreamRedactor(rules).redact) };
  }
  const redacted = redactFrameFields({ ...data, type: event.type }, rules);
  // Only what the event holds: a frame's absent fields come back empty.
  return { ...event, data: Object.fromEntries(Object.keys(data).map((name) => [name, redacted[name]])) };
}

/**
 * What waits for somebody's decision, and what became of it: for the people of
 * the session, as the frames that say so are.
 */
const EVENTS_OF_THE_PEOPLE: ReadonlySet<unknown> = new Set(["terminal.fanout.hold", "approval_resolved"]);

/** An event for somebody who only watches the session: without who did it, or none if it is not for them. */
function withoutPeople(event: Record<string, unknown>): Record<string, unknown>[] {
  if (EVENTS_OF_THE_PEOPLE.has(event.type)) {
    return [];
  }
  const { owner: _holder, principal: _person, ...data } = event.data as Record<string, unknown>;
  return [{ ...event, data }];
}

/**
 * Stored events as `recipient` may read them.
 *
 * The ring holds one copy for every reader. The policy a live screen is
 * redacted by for a role is applied here, asked for once for all of them, and
 * whoever only watches is not told of the people in the session.
 */
export async function redactEventsForRecipient(
  outputRules: OutputRules | undefined,
  events: Record<string, unknown>[],
  recipient: OutputRecipient,
): Promise<Record<string, unknown>[]> {
  const theirs = onlyWatches(recipient.ws) ? events.flatMap(withoutPeople) : events;
  const rules = (await outputRules?.(recipient)) ?? [];
  return rules.length === 0 ? theirs : theirs.map((event) => redactEvent(event, rules));
}
