//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How `uterm-ts watch` looks. Plain text: what a request says is shown, and never acted on by the terminal. */

import { humanSize } from "../tunnelclient/index.ts";
import { charWidth } from "../vt/index.ts";
import type { Content, Exchange, WatchModel } from "./watch-model.ts";

/** Lines that are neither requests nor details: the title, the names of the columns, the gap and the status. */
const FRAME_LINES = 4;

/** Cells of a request's URL that are shown in the list. */
const URL_WIDTH = 40;

/** Cells of the list when the details are beside it: half of them, and enough for a URL to be told from others. */
const HALF_WIDTH = 50;

/** Cells of the list that are not the URL's. */
const OTHER_COLUMNS = 35;

/** Everything that says how to show something, and is nothing to show: controls, marks of direction, ends of lines. */
const UNSEEN = /[\p{C}\p{Zl}\p{Zp}]/gu;

const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;

function visible(text: string): string {
  return text.replaceAll("\t", "    ").replace(UNSEEN, "\ufffd");
}

/** `text` in at most `width` cells, with an ellipsis when some of it is missing. */
export function cut(text: string, width: number): string {
  let used = 0;
  let fits = "";
  for (const character of text) {
    const cells = charWidth(character);
    if (used + cells > width) {
      return width < 1 ? "" : `${fits}…`;
    }
    used += cells;
    // Whether the ellipsis still has its cell after this one.
    if (used < width) {
      fits += character;
    }
  }
  return text;
}

/** `text` in exactly `width` cells. */
function cell(text: string, width: number): string {
  const short = cut(visible(text), width);
  const cells = [...short].reduce((sum, character) => sum + charWidth(character), 0);
  return short + " ".repeat(width - cells);
}

function row(
  marker: string,
  method: string,
  url: string,
  [status, duration, size]: readonly string[],
  urlWidth: number,
): string {
  return [
    `${marker} ${cell(method, 7)}`,
    cell(url, urlWidth),
    cell(status as string, 6),
    cell(duration as string, 8),
    size,
  ].join(" ");
}

function rowOf(marker: string, { method, url, answer }: Exchange, urlWidth: number): string {
  return row(
    marker,
    method,
    url,
    answer === undefined
      ? ["...", "-", "-"]
      : [String(answer.status), `${answer.durationMs.toFixed(0)}ms`, humanSize(answer.size)],
    urlWidth,
  );
}

/** The body as text, or what is known of one that did not come along. */
function bodyOf({ body, size, truncated, binary }: Content): string {
  if (body !== "") {
    return BASE64.test(body) ? Buffer.from(body, "base64").toString("utf8") : "(decode error)";
  }
  return truncated || binary ? `(${truncated ? "truncated" : "binary"}, ${humanSize(size)})` : "";
}

function contentLines(kind: string, content: Content): string[] {
  const lines = ["", `${kind} Headers`, ...content.headers.map(([name, value]) => `  ${visible(`${name}: ${value}`)}`)];
  const body = bodyOf(content);
  return body === "" ? lines : [...lines, "", `${kind} Body`, ...body.split(/\r?\n/).map(visible)];
}

/** A request and its answer in full. */
export function detailLines({ method, url, request, answer }: Exchange): string[] {
  return [
    visible(`${method} ${url}`),
    ...(answer === undefined ? [] : [visible(`${answer.status} ${answer.text} — ${answer.durationMs.toFixed(0)}ms`)]),
    ...contentLines("Request", request),
    ...(answer === undefined ? [] : contentLines("Response", answer)),
  ];
}

function statusBar({ tunnelId, connected, trouble, requests, layout, filter }: WatchModel): string {
  const connection = connected ? "Connected" : `Disconnected${trouble === "" ? "" : ` (${visible(trouble)})`}`;
  return ` ${tunnelId}  ${connection}  ${requests} requests  layout=${layout}  filter=${filter || "ALL"}  [l]ayout [f]ilter [q]uit`;
}

function linesOf(model: WatchModel): string[] {
  const { rows, cursor } = model;
  const alone = model.alone();
  if (alone !== undefined) {
    const room = Math.max(1, rows - 1);
    return [...alone.slice(model.scroll, model.scroll + room), " [j] down [k] up [esc] back [q]uit"];
  }
  const details = model.layout === "modal" ? [] : (model.details() ?? ["(select a request)"]);
  const beside = model.layout === "vertical";
  const width = Math.max(HALF_WIDTH, model.columns >> 1);
  const urlWidth = beside ? width - OTHER_COLUMNS : URL_WIDTH;
  // Half of the room is the list's, and whatever the details leave.
  const room = Math.max(0, rows - FRAME_LINES + (beside ? 1 : 0));
  const height = Math.max(1, beside ? room : Math.max(room >> 1, room - details.length));
  // The one that is looked at is never out of sight.
  const first = Math.max(0, cursor + 1 - height);
  const list = model
    .shown()
    .slice(first, first + height)
    .map((exchange, at) => rowOf(first + at === cursor ? ">" : " ", exchange, urlWidth));
  if (list.length === 0) {
    list.push("  (no requests)");
  }
  const title = `uterm watch — ${model.tunnelId}`;
  const names = row(" ", "Method", "URL", ["Status", "Dur", "Size"], urlWidth);
  if (beside) {
    const lines = [names, ...list];
    const shown = details.slice(0, height + 1);
    while (lines.length < shown.length) {
      lines.push("");
    }
    return [title, ...lines.map((line, at) => `${cell(line, width)} │ ${shown[at] ?? ""}`.trimEnd()), statusBar(model)];
  }
  return [title, names, ...list, "", ...details.slice(0, Math.max(0, room - list.length)), statusBar(model)];
}

/** The view as lines. None is wider than the terminal, and there are no more than it has. */
export function render(model: WatchModel): string[] {
  return linesOf(model)
    .slice(0, model.rows)
    .map((line) => cut(line, model.columns));
}
