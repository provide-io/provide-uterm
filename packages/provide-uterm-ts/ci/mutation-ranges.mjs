//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Partition a large TypeScript file without cutting through an enclosing mutation. */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Instrumenter } from "@stryker-mutator/instrumenter";

const name = process.argv[2];
const count = Number(process.argv[3]);
const content = readFileSync(name, "utf8");
const instrumenter = new Instrumenter({ debug() {}, info() {}, warn() {}, isDebugEnabled: () => false });
async function mutations(mutate) {
  const result = await instrumenter.instrument([{ name, content, mutate }], {
    plugins: null, ignorers: [], excludedMutations: [],
  });
  return result.mutants;
}

const all = await mutations(true);
const blocks = [];
for (const { location: {start, end} } of all.toSorted((a,b) => a.location.start.line - b.location.start.line)) {
  const last = blocks.at(-1);
  if (last && last.end >= start.line) {
    last.end = Math.max(last.end, end.line);
    last.size++;
  } else {
    blocks.push({ start: start.line, end: end.line, size: 1 });
  }
}
assert(Number.isSafeInteger(count) && count > 0 && count <= blocks.length);
const ranges = [];
let remaining = all.length;
let start = 0;
while (ranges.length < count) {
  const left = count - ranges.length;
  let size = blocks.shift().size;
  while (blocks.length >= left && (left === 1 || size + blocks[0].size / 2 <= remaining / left)) {
    size += blocks.shift().size;
  }
  const end = blocks.length ? blocks[0].start - 1 : content.split("\n").length - 1;
  ranges.push({start: {line:start, column:0}, end: {line:end, column:Number.MAX_SAFE_INTEGER}});
  remaining -= size;
  start = end + 1;
}

// Compare the actual mutations, including duplicate occurrences, before launching any tests.
// IDs are assigned independently on each run. Locations and replacements must match exactly.
const shape = ({ location, mutatorName, replacement }) => JSON.stringify([location, mutatorName, replacement]);
const parts = [];
for (const range of ranges) parts.push(await mutations([range]));
assert.deepEqual(parts.flat().map(shape).sort(), all.map(shape).sort(), "mutation ranges differ from the full file");
console.log(JSON.stringify({
  mutants: all.map(({id,location,mutatorName,replacement}) => ({id,location,mutatorName,replacement})),
  ranges: ranges.map(({start,end},i) => ({pattern: name + ":" + (start.line+1) + "-" + (end.line+1), size: parts[i].length})),
}));
