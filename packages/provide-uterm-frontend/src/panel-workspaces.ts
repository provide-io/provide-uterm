//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { Binding } from "./panel-layout.js";

type Layout = Binding | { dir: "col" | "row"; first: Layout; second: Layout; ratio: number };
type Starter = { name: string; description: string; layout: Layout };
const term = (slot: number, label = ""): Binding => ({ pane: "terminal", slot, label });
const desktop: Binding = { pane: "vnc", slot: 1, label: "" };
const row = (first: Layout, second: Layout, ratio = 0.5): Layout => ({ dir: "row", ratio, first, second });
const stack = (first: Layout, second: Layout): Layout => ({ dir: "col", ratio: 0.5, first, second });

// Templates arrange existing sources. They never launch commands or restore a lease.
export function starters(terminals: number): Starter[] {
  return [
    {
      name: "Pair programming",
      description: "Two views of one terminal",
      layout: row(term(1, "Editor"), term(1, "Review")),
    },
    {
      name: "Incident response",
      description: "Three terminals for shell, logs and metrics",
      layout: row(term(1, "Shell"), stack(term(2, "Logs"), term(3, "Metrics")), 0.58),
    },
    { name: "Remote support", description: "Desktop with a terminal alongside", layout: row(desktop, term(1), 0.65) },
    {
      name: "Agent workshop",
      description: "Two agents above a shared terminal",
      layout: stack(row(term(1, "Agent A"), term(2, "Agent B")), term(3, "Output")),
    },
    {
      name: "Infrastructure",
      description: "Four terminals in a grid",
      layout: stack(row(term(1), term(2)), row(term(3), term(4))),
    },
    {
      name: "Presentation",
      description: terminals ? "One full-size terminal" : "One full-size desktop",
      layout: terminals ? term(1) : desktop,
    },
    {
      name: "Investigation",
      description: "Compare history with live output",
      layout: stack(term(1, "History"), term(1, "Live")),
    },
  ];
}

function diagram(layout: Layout): HTMLElement {
  const box = document.createElement("span");
  if ("pane" in layout) {
    box.className = `slot ${layout.pane}`;
    box.textContent = (layout.pane === "vnc" ? "D" : "T") + layout.slot;
  } else {
    box.className = `plan ${layout.dir}`;
    const first = diagram(layout.first);
    const second = diagram(layout.second);
    first.style.flex = String(layout.ratio);
    second.style.flex = String(1 - layout.ratio);
    box.append(first, second);
  }
  return box;
}

export function renderStarters(
  list: HTMLElement,
  counts: { terminal: number; vnc: number },
  choose: (name: string, text: string) => void,
) {
  list.replaceChildren();
  for (const { name, description, layout } of starters(counts.terminal)) {
    const item = document.createElement("button");
    item.type = "button";
    const plan = diagram(layout);
    plan.setAttribute("aria-hidden", "true");
    const copy = document.createElement("span");
    const title = document.createElement("strong");
    title.textContent = name;
    copy.append(title, description);
    item.append(plan, copy);
    function missing(node: Layout): boolean {
      return "pane" in node ? counts[node.pane] < node.slot : missing(node.first) || missing(node.second);
    }
    item.disabled = missing(layout);
    item.onclick = () => choose(name, JSON.stringify({ version: 1, layout }, null, 2));
    list.append(item);
  }
}
