// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

// Use the frontend's own terminal as an independent oracle for the five SDKs.
const assert = require("node:assert/strict");
const { Terminal } = require("@xterm/xterm");
const fs = require("node:fs");

async function render(data) {
  const term = new Terminal({ cols: 80, rows: 24, allowProposedApi: true });
  try {
    await new Promise((done) => term.write(data, done));
    const b = term.buffer.active;
    const screen = [];
    const colors = [];
    for (let y = 0; y < 24; ++y) {
      const row = b.getLine(y);
      // Compare all 80 cells. xterm distinguishes erased cells from printed spaces.
      screen.push(row.translateToString(false));
      for (let x = 0; x < 80; ++x) {
        const cell = row.getCell(x);
        if (!cell.getChars().trim() && cell.isBgDefault()) continue;
        colors.push([x,y,cell.getFgColorMode(),cell.getFgColor(),cell.getBgColorMode(),cell.getBgColor(),cell.isBold(),
          cell.isDim(),cell.isInvisible(),cell.isItalic(),cell.isUnderline(),cell.isBlink(),
          cell.isInverse(),cell.isStrikethrough()]);
      }
    }
    const modes = term.modes;
    return {screen, x:b.cursorX, y:b.cursorY, buffer:b.type, colors,
      focus:modes.sendFocusMode, paste:modes.bracketedPasteMode, mouse:modes.mouseTrackingMode,
      cursorKeys:modes.applicationCursorKeysMode};
  } finally {
    term.dispose();
  }
}

async function main() {
  const cases = JSON.parse(fs.readFileSync(0, "utf8"));
  for (const row of cases) {
    const reference = await render(row.input);
    if (row.name === "claude") {
      assert.equal(reference.screen[0].trimEnd(), "Welcome to Claude Code v2.1.358");
      assert.equal(reference.screen[2].trim(), "Let's get started.");
      assert.equal(reference.buffer, "normal");
      assert.ok(reference.colors.some(cell => cell[7]), "expected dim text");
    } else {
      assert.equal(reference.screen[0], "Shared terminal".padEnd(80));
      assert.equal(reference.buffer, "alternate");
    }
    for (const [path, bytes] of Object.entries(row.streams)) {
      const result = await render(bytes);
      try {
        assert.deepEqual(result, reference);
        assert.match(bytes, /\x1b\[>4;2m/);
      } catch(error) {
        console.error(row.name, path, error.message.slice(0, 1000));
        process.exitCode=1;
      }
    }
    console.log(row.name, reference.x, reference.y, reference.buffer, reference.colors.length);
  }
}
main().catch(error=>{console.error(error.message);process.exitCode=1});
