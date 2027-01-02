//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { Definition, Field } from "./catalog.ts";

// FastMCP accepts JSON containers and null encoded in a string. Leave
// scalar strings alone so, for example, "1e2" cannot become an integer.
function unpack(value: string): unknown {
  try {
    const parsed: unknown = JSON.parse(value);
    return typeof parsed === "object" ? parsed : value;
  } catch {
    return value;
  }
}

type Report = (type: string, message: string, index?: number) => void;
function numeric(kind: "integer" | "number", value: unknown, report: Report) {
  if (typeof value === "boolean") return Number(value);
  if (typeof value === "string") {
    const raw = value.trim();
    if (kind === "integer") {
      if (!/^[+-]?\d+(?:_\d+)*(?:\.0+)?$/.test(raw)) {
        return report("int_parsing", "Input should be a valid integer, unable to parse string as an integer");
      }
    } else {
      if (/^[+-]?inf(?:inity)?$/i.test(raw)) return raw.startsWith("-") ? -Infinity : Infinity;
      if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(raw.replaceAll(/(?<=\d)_(?=\d)/g, ""))) {
        return report("float_parsing", "Input should be a valid number, unable to parse string as a number");
      }
    }
    value = Number(raw.replaceAll("_", ""));
  }
  if (typeof value !== "number") {
    return kind === "integer"
      ? report("int_type", "Input should be a valid integer")
      : report("float_type", "Input should be a valid number");
  }
  if (kind === "integer" && !Number.isInteger(value))
    return report("int_from_float", "Input should be a valid integer, got a number with a fractional part");
  return value;
}

function field([kind, fallback]: Field, raw: unknown, report: Report): unknown {
  if (raw === undefined) return fallback === undefined ? report("missing", "Field required") : fallback;
  const value = typeof raw === "string" && (kind !== "string" || fallback === null) ? unpack(raw) : raw;
  if (value === null && fallback === null) return null;
  if (kind === "string")
    return typeof value === "string" ? value : report("string_type", "Input should be a valid string");
  if (kind === "array") {
    if (!Array.isArray(value)) return report("list_type", "Input should be a valid list");
    // Report the first malformed list item, then validate the remaining fields.
    const index = value.findIndex((item) => typeof item !== "string");
    if (index !== -1) return report("string_type", "Input should be a valid string", index);
    return value;
  }
  return numeric(kind, value, report);
}

/** Validate in declaration order. Errors report the field, never its value. */
export function readArguments(
  { name, fields }: Definition,
  input: Record<string, unknown>,
): Record<string, unknown> | string {
  const args: Record<string, unknown> = {};
  const errors: string[] = [];
  for (const [key, spec] of Object.entries(fields)) {
    args[key] = field(spec, input[key], (type, message, index) => {
      const loc = index === undefined ? key : `${key}.${index}`;
      errors.push(`\n${loc}\n  ${message} [type=${type}]`);
    });
  }
  if (!errors.length) return args;
  const count = errors.length;
  return `Error executing tool ${name}: ${count} validation error${count === 1 ? "" : "s"} for ${name}Arguments${errors.join("")}`;
}
