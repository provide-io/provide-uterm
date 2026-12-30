//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { parseLayout, serializeLayout } from "./panel-layout.js";
import { makeIdGen } from "./panels-model.js";

// Public labels and geometry are local to this origin. A dashboard selection is
// short-lived, tab-local and separate from the URL and persistent layout data.
export const layoutPrefix = "uterm.layout.v1.";
const requestKey = "uterm.layout-request.v1";
const lifetime = 30_000;

export function validLayoutName(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= 48 &&
    value === value.trim() &&
    !/[\p{Cc}\p{Cf}]/u.test(value)
  );
}

function validSources(ids: readonly string[]) {
  return (
    ids.length >= 2 &&
    ids.length <= 4 &&
    new Set(ids).size === ids.length &&
    ids.every((id) => typeof id === "string" && /^[A-Za-z0-9_-]{1,64}$/.test(id))
  );
}

function compatiblePlan(name: string, count: number) {
  if (!validLayoutName(name)) return null;
  const text = localStorage.getItem(layoutPrefix + name);
  if (!text) return null;
  try {
    const { root, bindings } = parseLayout(text, makeIdGen(), { terminal: count, vnc: 0 });
    // A layout can have multiple views of a terminal but must cover every selection.
    if (new Set(Array.from(bindings.values(), (binding) => binding.slot)).size !== count) return null;
    return serializeLayout(root, (id) => {
      const binding = bindings.get(id);
      if (!binding) throw new Error("Missing pane");
      return binding;
    });
  } catch {
    return null;
  }
}

export function compatibleLayouts(ids: readonly string[]): string[] {
  if (!validSources(ids)) return [];
  try {
    return Object.keys(localStorage)
      .filter((key) => key.startsWith(layoutPrefix))
      .map((key) => key.slice(layoutPrefix.length))
      .filter((name) => compatiblePlan(name, ids.length) !== null)
      .sort();
  } catch {
    return [];
  }
}

function query(ids: readonly string[]) {
  return `?term=${ids.join(",")}&fill=terminal${ids.length > 2 ? "&arrange=grid" : ""}`;
}

export function clearLayoutRequest() {
  try {
    sessionStorage.removeItem(requestKey);
  } catch {
    /* Ordinary navigation must work without storage. */
  }
}

export function queueLayout(ids: readonly string[], name: string, href?: string): void {
  clearLayoutRequest();
  if (!validSources(ids)) throw new Error("Choose two to four different live terminals.");
  const search = query(ids);
  const destination = new URL(href ?? `/assets/panels.html${search}`, location.origin);
  if (
    destination.origin !== location.origin ||
    !destination.pathname.endsWith("/panels.html") ||
    destination.search !== search ||
    destination.hash ||
    destination.username ||
    destination.password
  ) {
    throw new Error("Open Panels from this dashboard with the selected terminals.");
  }
  try {
    const plan = compatiblePlan(name, ids.length);
    if (plan) {
      sessionStorage.setItem(
        requestKey,
        JSON.stringify({
          name,
          plan,
          path: destination.pathname,
          ids,
          at: Date.now(),
        }),
      );
      return;
    }
  } catch {
    throw new Error("Browser storage is unavailable. Open without a saved layout.");
  }
  throw new Error("Choose a saved layout that uses all selected terminals.");
}

type Handoff = { name: string; plan: string } | { problem: string } | null;

export function takeLayoutRequest(): Handoff {
  try {
    const raw = sessionStorage.getItem(requestKey);
    if (!raw) return null;
    sessionStorage.removeItem(requestKey);
    // A copied link, an external arrival and a changed source order should all
    // behave like a plain Panels visit, even if a previous navigation failed.
    if (!document.referrer || new URL(document.referrer).origin !== location.origin || raw.length > 70000) return null;
    const intent = JSON.parse(raw);
    if (
      !intent ||
      !Array.isArray(intent.ids) ||
      !validSources(intent.ids) ||
      !validLayoutName(intent.name) ||
      !Number.isSafeInteger(intent.at) ||
      intent.path !== location.pathname ||
      !location.pathname.endsWith("/panels.html") ||
      location.hash ||
      location.search !== query(intent.ids)
    )
      return null;
    const age = Date.now() - intent.at;
    if (age < 0 || age > lifetime) return null;
    const plan = compatiblePlan(intent.name, intent.ids.length);
    if (!plan || plan !== intent.plan)
      return { problem: "Saved layout changed or was removed. Using the default layout." };
    return { name: intent.name, plan };
  } catch {
    return null;
  }
}
