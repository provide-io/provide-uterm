//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { IdGen, Node, PaneType } from "./panels-model.js";

export interface Binding {
  pane: PaneType;
  slot: number;
  label: string;
}

export function serializeLayout(root: Node, binding: (id: string) => Binding): string {
  function encode(node: Node): unknown {
    if (node.kind === "leaf") {
      const { pane, slot, label } = binding(node.id);
      return { pane, slot, label };
    }
    return { dir: node.dir, ratio: node.ratio, first: encode(node.first), second: encode(node.second) };
  }
  return JSON.stringify({ version: 1, layout: encode(root) }, null, 2);
}

export function parseLayout(text: string, next: IdGen, counts: Record<PaneType, number>) {
  const invalid = () => new Error("Use a version 1 layout with up to 24 panes and 12 split levels.");
  if (text.length > 65536) throw invalid();
  let data: { version?: unknown; layout?: unknown };
  try {
    data = JSON.parse(text);
  } catch {
    throw invalid();
  }
  if (data?.version !== 1) throw invalid();
  const bindings = new Map<string, Binding>();
  function decode(value: unknown, depth: number): Node {
    if (!value || typeof value !== "object" || depth > 12) throw invalid();
    const obj = value as Record<string, unknown>;
    const id = next();
    if ("pane" in obj) {
      const { pane, slot, label } = obj;
      if (
        (pane !== "terminal" && pane !== "vnc") ||
        typeof slot !== "number" ||
        !Number.isSafeInteger(slot) ||
        slot < 1 ||
        typeof label !== "string" ||
        label.length > 32 ||
        /[\p{Cc}\p{Cf}]/u.test(label) ||
        bindings.size >= 24
      )
        throw invalid();
      if (slot > counts[pane])
        throw new Error(`Missing ${pane} source ${slot}. Open panels with the required sources first.`);
      bindings.set(id, { pane, slot, label });
      return { kind: "leaf", id, pane };
    }
    const { dir, ratio, first, second } = obj;
    if ((dir !== "row" && dir !== "col") || typeof ratio !== "number" || ratio < 0.1 || ratio > 0.9) throw invalid();
    return { kind: "split", id, dir, ratio, first: decode(first, depth + 1), second: decode(second, depth + 1) };
  }
  return { root: decode(data.layout, 0), bindings };
}
