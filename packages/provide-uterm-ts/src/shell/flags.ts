//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What `render` and `cast` have in common: their flags, and how they fail.
 *
 * Port of `provide.uterm.shell.commands._flags` and of how both commands take
 * their line apart.
 */

import { PY_SPACE_CLASS, pyRepr } from "../pycompat/index.ts";
import { type ColorMode, SGR_EMITTERS } from "../render/image.ts";
import { MAX_COLS, MAX_ROWS } from "../render/picture.ts";
import type { CommandResult } from "./dispatcher.ts";
import { errorMsg, PROMPT } from "./output.ts";
import { download, type Send } from "./web.ts";

/** The highest speed, which no terminal shows either. */
export const MAX_FPS = 1000;

const WHOLE = /^[0-9]+$/;
const DECIMAL = /^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)$/;
const SPACES = new RegExp(`${PY_SPACE_CLASS}+`);

/** Why a command does nothing. Its text is what the user is told. */
export class CommandError extends Error {}

/** What a line says. */
export interface Flags {
  mode: ColorMode;
  cols: number;
  rows: number;
  /** The speed, if one is said. */
  fps: number | undefined;
  loop: boolean;
  url: string;
}

/** The value of `flag`, from 1 to `highest`. */
function wholeNumber(flag: string, value: string, highest: number): number {
  if (!WHOLE.test(value) || Number(value) < 1 || Number(value) > highest) {
    throw new CommandError(`invalid ${flag} value: ${value}`);
  }
  return Number(value);
}

/** The value of `flag`, above 0 and at most {@link MAX_FPS}. */
function speed(flag: string, value: string): number {
  if (!DECIMAL.test(value) || Number(value) <= 0 || Number(value) > MAX_FPS) {
    throw new CommandError(`invalid ${flag} value: ${value}`);
  }
  return Number(value);
}

function colorMode(value: string): ColorMode {
  if (!Object.hasOwn(SGR_EMITTERS, value)) {
    throw new CommandError(`unknown mode ${pyRepr(value)} (use truecolor, 256, or 16)`);
  }
  return value as ColorMode;
}

type Setter = (flags: Flags, flag: string, value: string) => void;

const SPEED: Readonly<Record<string, Setter>> = {
  "--fps": (flags, flag, value) => {
    flags.fps = speed(flag, value);
  },
};
const PICTURE: Readonly<Record<string, Setter>> = {
  ...SPEED,
  "--mode": (flags, _flag, value) => {
    flags.mode = colorMode(value);
  },
  "--cols": (flags, flag, value) => {
    flags.cols = wholeNumber(flag, value, MAX_COLS);
  },
  "--rows": (flags, flag, value) => {
    flags.rows = wholeNumber(flag, value, MAX_ROWS);
  },
};

/**
 * Take a command's line apart. The last URL counts, and a flag without the
 * value it needs is none.
 *
 * @param sized Whether the command has a colour mode and a size.
 * @throws {CommandError} On a flag or a value that is none, or without a URL.
 */
export function parseFlags(argument: string, usage: string, sized: boolean): Flags {
  const flags: Flags = { mode: "truecolor", cols: 80, rows: 24, fps: undefined, loop: false, url: "" };
  const setters = sized ? PICTURE : SPEED;
  const words = argument.split(SPACES).filter((word) => word !== "");
  for (let i = 0; i < words.length; i += 1) {
    const word = words[i] as string;
    const value = words[i + 1];
    const set = Object.hasOwn(setters, word) ? setters[word] : undefined;
    if (set !== undefined && value !== undefined) {
      set(flags, word, value);
      i += 1;
    } else if (word === "--loop") {
      flags.loop = true;
    } else if (word.startsWith("--")) {
      throw new CommandError(`unknown flag: ${word}`);
    } else {
      flags.url = word;
    }
  }
  if (flags.url === "") {
    throw new CommandError(`usage: ${usage}`);
  }
  return flags;
}

/** Do what a command says, or say why not. */
export async function answered(work: () => Promise<CommandResult>): Promise<CommandResult> {
  try {
    return await work();
  } catch (error) {
    if (error instanceof CommandError) {
      return [errorMsg(error.message) + PROMPT];
    }
    throw error;
  }
}

/** The file that a command plays. */
export async function fetched(url: string, send: Send | undefined): Promise<Uint8Array> {
  return download(url, send).catch((error: Error) => {
    throw new CommandError(`cannot fetch: ${error.message}`);
  });
}
